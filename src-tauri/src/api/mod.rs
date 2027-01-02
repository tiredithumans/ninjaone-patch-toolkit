pub mod actions;
pub mod activities;
pub mod devices;
pub mod jobs;
pub mod lookups;
mod paging;
pub mod patches;

pub use paging::ProgressFn;

use anyhow::{Context, Result, bail};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

use crate::auth::{AuthState, TenantStamp, is_tenant_moved};
use crate::error::{redirect_hint, truncate_body};

const MAX_RETRIES: u8 = 3;
/// The longest `Retry-After` this client sits out. The header is server-controlled,
/// and an uncapped value parked the request — and, on a dispatch, the operator's
/// whole batch — for as long as the server cared to ask, with nothing on screen.
const MAX_RETRY_AFTER_SECS: u64 = 60;
/// The most [`backoff`] stretches a delay, as a fraction of it. Without it every
/// leg of a query that failed together retried together, in lockstep, at 2, 4 and
/// 8 s — re-creating the burst that failed them.
const MAX_BACKOFF_JITTER: f64 = 0.25;
/// The most added to a 429's wait, for the same reason. It is added twice: to the
/// shared deadline, and again by each request as the pause releases it — the deadline
/// is one instant for every waiter, so jitter on it alone moved the burst without
/// spreading it.
const MAX_RATE_LIMIT_JITTER_MS: u64 = 1000;
/// How long one cursor page may take end to end, in place of the client's 45 s.
///
/// NinjaOne advances a scan's position when it *serves* a page, not when the client
/// receives it, so a page the client stopped waiting for at 45 s and the backend went
/// on to serve was lost by construction: the re-read is answered with the next page,
/// and the scan ends short of its count and starts over. The 563,255-row software
/// feed lost a page to that timeout every 19–85 pages on 2026-10-26. Waiting longer
/// turns a slow page into a page. It stays under the 120 s `expires` NinjaOne stamps
/// on a cursor (`log_cursor_opened`), past which the page would find its cursor gone
/// anyway; connecting keeps its own 15 s budget (`state::build_http_client`).
const CURSOR_PAGE_TIMEOUT: Duration = Duration::from_secs(100);
/// The longest body [`decode_response`] keeps as a bare string rather than refusing
/// it as "not JSON": room for an activity-series uid, nothing like a page.
const MAX_BARE_TOKEN: usize = 128;

/// The failure of a [`ReplaySafety::ActOnce`] request that may nonetheless have
/// reached NinjaOne: a timeout or a connection lost after the request was sent, a
/// 5xx (the gateway may have failed *after* the job reached the device queue), or a
/// 2xx whose body could not be read.
///
/// The dispatch site turns this into `JobState::Unknown` — polled, never replayed —
/// rather than a terminal `Failed`. It is a type rather than a phrase in the message
/// because the classification used to be `msg.contains("may already")`, which only
/// the timeout arm produced, so a 5xx on an apply read as a definite failure while
/// the device could be installing patches. Test with [`is_outcome_unknown`], which
/// sees through any `.context()` layered on top.
#[derive(Debug)]
pub struct OutcomeUnknown(pub String);

impl fmt::Display for OutcomeUnknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} — the action may already be queued in NinjaOne. It was NOT retried; check \
             the device's activity feed before trying again",
            self.0
        )
    }
}

impl std::error::Error for OutcomeUnknown {}

/// Whether `err` (or anything it wraps) is an [`OutcomeUnknown`].
pub fn is_outcome_unknown(err: &anyhow::Error) -> bool {
    err.downcast_ref::<OutcomeUnknown>().is_some()
}

/// The failure of a [`ReplaySafety::CursorPage`] request whose response was lost
/// after the request may have reached NinjaOne: a timeout or a connection lost in
/// flight, a 5xx, or a 2xx whose body could not be read.
///
/// NinjaOne keeps a scan's position server-side, keyed by the cursor's stable
/// `name`, so the server may already have advanced past the page we never saw, and
/// re-sending the name would be answered with the *next* page — a whole `pageSize`
/// of rows skipped without an error. So the retry loop never re-sends it blindly:
/// the pagination loop either re-reads the page under a check that the scan ends at
/// its announced count, or starts the scan over. Test with
/// [`is_cursor_replay_unsafe`], which sees through any `.context()` layered on top.
#[derive(Debug)]
struct CursorReplayUnsafe {
    why: String,
    /// NinjaOne answered 2xx, so it has certainly moved past this page and a re-read
    /// could only skip it. A timeout or a 5xx may have been lost before the backend
    /// served anything.
    served: bool,
}

impl fmt::Display for CursorReplayUnsafe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} — the server may already have moved its cursor past this page",
            self.why
        )
    }
}

impl std::error::Error for CursorReplayUnsafe {}

/// Whether `err` (or anything it wraps) is a [`CursorReplayUnsafe`].
fn is_cursor_replay_unsafe(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CursorReplayUnsafe>().is_some()
}

/// Whether `err` is a [`CursorReplayUnsafe`] whose page NinjaOne may never have
/// served, so asking for it again might return it.
fn cursor_page_may_be_unserved(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CursorReplayUnsafe>()
        .is_some_and(|lost| !lost.served)
}

/// A successful response read whole by [`NinjaApiClient::fetch`].
struct Fetched {
    status: StatusCode,
    content_type: String,
    bytes: bytes::Bytes,
}

/// Marks a failure that came after a 2xx: the body could not be read or decoded.
/// The callers type it — an acting POST as an [`OutcomeUnknown`], a cursor page as
/// a served [`CursorReplayUnsafe`] — where every failure before the 2xx is already
/// typed by [`NinjaApiClient::send_with_retry`].
#[derive(Debug)]
struct UnreadBody;

impl fmt::Display for UnreadBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the response body could not be read")
    }
}

impl std::error::Error for UnreadBody {}

/// Whether `err` (or anything it wraps) is an [`UnreadBody`].
fn is_unread_body(err: &anyhow::Error) -> bool {
    err.downcast_ref::<UnreadBody>().is_some()
}

/// A [`ReplaySafety::CursorPage`] request NinjaOne answered `400`.
///
/// The field has seen NinjaOne cursors break on their own and be refused with
/// `400 Invalid cursor.` mid-scan. That used to fail the fetch on a first read,
/// while the same refusal of a re-read restarted the scan; now both restart it,
/// under [`paging::SCAN_RESTARTS`]. A request that opens a scan carries no cursor,
/// so a 400 there — a filter NinjaOne rejects — still fails at once.
#[derive(Debug)]
struct CursorRefused;

impl fmt::Display for CursorRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NinjaOne refused the scan's cursor")
    }
}

impl std::error::Error for CursorRefused {}

/// Whether `err` (or anything it wraps) is a [`CursorRefused`].
fn is_cursor_refused(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CursorRefused>().is_some()
}

/// A response this client gave up on because NinjaOne answered with something other
/// than a success, kept as a type so a caller branches on the status
/// ([`status_of`]) instead of on the message — which is the text such a failure has
/// always carried, unchanged.
#[derive(Debug)]
pub struct HttpFailure {
    pub status: StatusCode,
    message: String,
}

impl fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HttpFailure {}

/// The status NinjaOne refused or failed the request with, if `err` (or anything it
/// wraps) is an [`HttpFailure`].
pub fn status_of(err: &anyhow::Error) -> Option<StatusCode> {
    err.downcast_ref::<HttpFailure>().map(|f| f.status)
}

/// Which cause the frontend has words for (`error::ERR_*`), when `err` is one of
/// them: NinjaOne rate-limiting, refusing access or failing, or the request never
/// getting an answer at all. `None` for everything else, which is shown as its own
/// message — a 400 naming a rejected filter, a guardrail, a decode failure.
///
/// A lost cursor page counts as NinjaOne failing whichever way it was lost: a
/// gateway error, or a page it took past the timeout to serve.
pub fn failure_code(err: &anyhow::Error) -> Option<&'static str> {
    use crate::error::{ERR_ACCESS, ERR_NETWORK, ERR_RATE_LIMITED, ERR_SERVER};
    if let Some(status) = status_of(err) {
        return match status {
            StatusCode::TOO_MANY_REQUESTS => Some(ERR_RATE_LIMITED),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Some(ERR_ACCESS),
            s if s.is_server_error() => Some(ERR_SERVER),
            _ => None,
        };
    }
    if is_cursor_replay_unsafe(err) {
        return Some(ERR_SERVER);
    }
    err.chain()
        .any(|cause| cause.downcast_ref::<reqwest::Error>().is_some())
        .then_some(ERR_NETWORK)
}

/// Asked before every attempt of an acting request; an `Err` stops it unsent and
/// says why. See [`NinjaApiClient::with_send_guard`].
pub type SendGuard = Arc<dyn Fn() -> Result<(), SendRefused> + Send + Sync>;

/// What a device whose session ended before its request went out records instead
/// of a send. Here rather than at the dispatch site because a moved tenant is
/// refused in this module, and reads as the same thing.
pub const NOT_SENT_SESSION_ENDED: &str =
    "not sent: you signed in again or switched instance while the batch was dispatching";

/// An acting request its [`SendGuard`] stopped before an attempt went out, with the
/// reason the device's job records. Every earlier attempt was a definite rejection
/// (429, 401), so the action did not reach the device: the dispatch site records it
/// as not sent, never as unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendRefused(pub &'static str);

impl fmt::Display for SendRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for SendRefused {}

/// The [`SendRefused`] in `err` (or anything it wraps), if a refusal is what stopped it.
pub fn send_refusal(err: &anyhow::Error) -> Option<SendRefused> {
    err.downcast_ref::<SendRefused>().copied()
}

/// Whether a request may be replayed after a failure whose outcome is ambiguous.
///
/// Reads are naturally idempotent. A POST that *acts* — reboot, script run, patch
/// apply — is not, and NinjaOne v2 offers no idempotency-key header, so a replayed
/// dispatch runs the script a second time on the device.
///
/// It governs the arms that cannot tell "rejected" from "accepted": a transport
/// failure after send, a 5xx, an unreadable 2xx body. An `ActOnce` request fails
/// those with [`OutcomeUnknown`] instead of replaying. Server *rejections* (429,
/// 401) are replayed regardless of the policy: the gateway refused the request
/// before it ever reached the device queue, so re-sending cannot double-execute
/// anything.
///
/// A cursor page sits between the two. Reading it changes nothing on a device, but
/// it does move the scan's server-side position, so a lost response cannot be
/// re-asked for blindly: `CursorPage` fails those same arms with
/// [`CursorReplayUnsafe`], and the pagination loop decides between a checked re-read
/// and a fresh scan. A connect failure, 429 and 401 never
/// reached the handler and are retried as for `Idempotent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplaySafety {
    Idempotent,
    CursorPage,
    ActOnce,
}

#[derive(Clone)]
pub struct NinjaApiClient {
    http: reqwest::Client,
    auth: AuthState,
    send_guard: Option<SendGuard>,
    /// When the last 429 said this client may send again; shared by every clone.
    ///
    /// A rate limit is the tenant's, not the request's, but only the request that
    /// drew the 429 used to wait: a query's seven concurrent legs, up to eight
    /// poller reads and the `/jobs` poll kept sending into it and drew 429s of
    /// their own. Every attempt now waits this out before it asks for a token. A
    /// `std` mutex because it is only ever held to copy or bump an `Instant`, never
    /// across an await.
    paused_until: Arc<Mutex<Option<Instant>>>,
    /// [`CURSOR_PAGE_TIMEOUT`]; a field only so the tests can shorten it.
    cursor_page_timeout: Duration,
}

impl NinjaApiClient {
    pub fn new(http: reqwest::Client, auth: AuthState) -> Self {
        Self {
            http,
            auth,
            send_guard: None,
            paused_until: Arc::new(Mutex::new(None)),
            cursor_page_timeout: CURSOR_PAGE_TIMEOUT,
        }
    }

    /// This client with cursor pages timing out after `timeout`, so a test can lose
    /// one in milliseconds.
    #[cfg(test)]
    pub(crate) fn with_cursor_page_timeout(mut self, timeout: Duration) -> Self {
        self.cursor_page_timeout = timeout;
        self
    }

    /// A clone whose [`ReplaySafety::ActOnce`] requests ask `guard` before every
    /// attempt, the retries included, and fail with its [`SendRefused`] once it says no.
    ///
    /// A dispatch checks that it may still send before it does, but a 429 then parks the
    /// request for up to a minute per retry, and a 401 re-sends at once with a fresh
    /// token. Every attempt read the token live from the shared `AuthState`, so a
    /// sign-out and another operator's sign-in during that wait re-sent the
    /// departed session's reboot under the new operator's grant, and a maintenance
    /// window that closed during it did not stop the retry either. The guard is asked
    /// after the token is in hand, the last point before the bytes leave.
    ///
    /// A tenant switch no longer needs the guard: every request, reads included, is
    /// stamped with the tenant its URL was built for, and
    /// [`AuthState::access_token_for`] refuses a token once that tenant has moved
    /// (see [`Self::send_with_retry`]). The guard remains for what the stamp cannot
    /// see — the session ending under an unchanged tenant, and whatever else the
    /// dispatch holds its sends to (`dispatch::send_guard`).
    ///
    /// The clone shares the rate-limit pause with `self`: a dispatch is as subject
    /// to the tenant's 429 as the query that drew it.
    pub fn with_send_guard(&self, guard: SendGuard) -> Self {
        Self {
            send_guard: Some(guard),
            ..self.clone()
        }
    }

    /// How much of the shared rate-limit pause is left, if any. The lock is held
    /// only to copy the deadline.
    fn pause_left(&self) -> Option<Duration> {
        let until = *self
            .paused_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        pause_remaining(until, Instant::now())
    }

    /// Extends the shared pause to `until`. Never shortens it: a later 429 with a
    /// smaller `Retry-After` does not lift the wait an earlier one asked for.
    fn pause_until(&self, until: Instant) {
        let mut paused = self
            .paused_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if paused.is_none_or(|current| current < until) {
            *paused = Some(until);
        }
    }

    /// Issues a request against `{base}/api/v2{path}`, refreshing the bearer token
    /// and retrying per `replay` (see [`ReplaySafety`]), and decodes the success
    /// body into a [`Value`].
    ///
    /// For an `ActOnce` request a body that cannot be read is an [`OutcomeUnknown`]:
    /// the server already answered 2xx, so the action was accepted even though we
    /// cannot say what it reported.
    ///
    /// The paginated fetchers and the two row lists deliberately do **not** go
    /// through here — see [`Self::request_page`] and [`Self::get_decoded`].
    /// Everything else (the single-shot GETs and the acting POSTs) returns small
    /// bodies where a `Value` costs nothing.
    async fn request_raw(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        replay: ReplaySafety,
    ) -> Result<Value> {
        let decoded = self
            .fetch(method, path, query, body, replay)
            .await
            .and_then(|fetched| decode_response(&fetched));
        decoded.map_err(|err| {
            // Only a failure past the 2xx is unknown here: `send_with_retry`
            // already typed every one before it, and a 2xx body that cannot be read
            // or decoded means the action was accepted all the same.
            if replay == ReplaySafety::ActOnce && is_unread_body(&err) {
                err.context(OutcomeUnknown(
                    "NinjaOne accepted the request but its response could not be read".into(),
                ))
            } else {
                err
            }
        })
    }

    /// [`Self::send_with_retry`] plus reading the success body whole, under one
    /// retry budget and one tenant stamp.
    ///
    /// An `Idempotent` read whose body is cut off — a connection reset mid-body, or
    /// the client's 45 s total timeout running out while the bytes arrive — is asked
    /// for again, after the same [`backoff`] and within the same [`MAX_RETRIES`] as a
    /// failure before the headers. The body used to be read by each caller, outside
    /// the retry loop, so such a reset failed the opening page of every `/queries/*`
    /// scan, a `/devices-detailed` page, the lookups and the job poll outright. A
    /// cursor page and an acting POST are never re-sent here: their body failure is
    /// an [`UnreadBody`], which the caller types as a lost page or an unknown outcome.
    async fn fetch(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        replay: ReplaySafety,
    ) -> Result<Fetched> {
        let tenant = self.auth.tenant_stamp();
        let mut attempt = 0u8;
        loop {
            let resp = self
                .send_with_retry(
                    &method,
                    path,
                    query,
                    body.as_ref(),
                    replay,
                    &tenant,
                    &mut attempt,
                )
                .await?;
            let status = resp.status();
            let content_type = resp
                .headers()
                .get("Content-Type")
                .and_then(|h| h.to_str().ok())
                .unwrap_or("")
                .to_string();
            match resp.bytes().await {
                Ok(bytes) => {
                    return Ok(Fetched {
                        status,
                        content_type,
                        bytes,
                    });
                }
                Err(e) if replay == ReplaySafety::Idempotent && attempt < MAX_RETRIES => {
                    attempt += 1;
                    warn!(%method, path, ?e, attempt, "response body cut off, retrying");
                    wait_before_retry(backoff(attempt)).await;
                }
                Err(e) => {
                    return Err(anyhow::Error::new(e)
                        .context("read body")
                        .context(UnreadBody));
                }
            }
        }
    }

    /// The shared request + retry loop, returning the successful response with its
    /// body unread so the caller can decode it however it likes.
    ///
    /// Split from [`Self::request_raw`] so the typed page decoder can reuse the
    /// retry policy verbatim instead of growing a second copy of it — the arms here
    /// (`ActOnce` → [`OutcomeUnknown`] and `CursorPage` → [`CursorReplayUnsafe`] on
    /// an in-flight failure or a 5xx, `Idempotent`-only retries on timeout/5xx,
    /// connect retries for everything but `ActOnce`, 429/401 for all) are what keep
    /// an acting POST from being replayed into a second reboot and a cursor from
    /// being replayed past a page.
    ///
    /// Each attempt first sits out the client-wide 429 pause (not an attempt in
    /// itself), then asks for a token bound to the tenant the URL was built for. A
    /// tenant switch during a wait aborts the request with
    /// [`crate::auth::TenantMoved`] — no retry, and no token invalidated, because
    /// sending it would have handed the new tenant's bearer token to the old host
    /// and let that host's 401 invalidate the new tenant's live token, up to three
    /// refresh grants per request.
    ///
    /// `attempt` is shared with [`Self::fetch`], which re-enters this loop when an
    /// `Idempotent` body is cut off, so the two draw on one [`MAX_RETRIES`].
    #[allow(clippy::too_many_arguments)]
    async fn send_with_retry(
        &self,
        method: &Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
        replay: ReplaySafety,
        tenant: &TenantStamp,
        attempt: &mut u8,
    ) -> Result<reqwest::Response> {
        let url = format!("{}/api/v2{path}", tenant.base_url());
        loop {
            // Re-read after every sleep: another request's 429 may have pushed the
            // deadline out while this one was waiting.
            while let Some(wait) = self.pause_left() {
                debug!(%method, %url, ?wait, "waiting out a rate limit");
                tokio::time::sleep(wait).await;
                // The deadline releases every waiter at the same instant, so each
                // staggers its own re-send; otherwise the burst that drew the 429
                // comes back as one. A 429 drawn meanwhile extends the pause, and
                // the loop sits that out too.
                tokio::time::sleep(rate_limit_jitter()).await;
            }
            let token = match self.auth.access_token_for(tenant).await {
                Ok(token) => token,
                // Every earlier attempt was a rejection (429, 401), so an action
                // stopped here never reached a device: "not sent", like the guard.
                Err(e) if replay == ReplaySafety::ActOnce && is_tenant_moved(&e) => {
                    warn!(%method, %url, attempt = *attempt, "acting request stopped: the tenant changed");
                    return Err(e.context(SendRefused(NOT_SENT_SESSION_ENDED)));
                }
                Err(e) => {
                    if is_tenant_moved(&e) {
                        warn!(%method, %url, attempt = *attempt, "request abandoned: the tenant changed");
                    }
                    return Err(e);
                }
            };
            if replay == ReplaySafety::ActOnce
                && let Some(guard) = &self.send_guard
                && let Err(refused) = guard()
            {
                warn!(%method, %url, attempt = *attempt, why = refused.0, "acting request stopped");
                return Err(anyhow::Error::new(refused));
            }
            debug!(%method, %url, "http request");
            let mut req = self
                .http
                .request(method.clone(), &url)
                .bearer_auth(&token)
                .header("Accept", "application/json");
            if !query.is_empty() {
                req = req.query(query);
            }
            if let Some(b) = body {
                req = req.json(b);
            }
            if replay == ReplaySafety::CursorPage {
                req = req.timeout(self.cursor_page_timeout);
            }

            let resp = match req.send().await {
                Ok(r) => r,
                // A read is asked for again whatever cut it off: a timeout, a
                // connect failure, or a connection reset before the headers. Only a
                // request that could not be built is not worth repeating.
                Err(e)
                    if !e.is_builder()
                        && *attempt < MAX_RETRIES
                        && replay == ReplaySafety::Idempotent =>
                {
                    *attempt += 1;
                    warn!(
                        ?e,
                        attempt = *attempt,
                        "request failed in transit, retrying"
                    );
                    wait_before_retry(backoff(*attempt)).await;
                    continue;
                }
                // The body may already have been on the wire when the clock ran out or
                // the connection dropped, so the action may have been queued even
                // though we never saw the response. Replaying would risk a second
                // reboot / script run, and calling it Failed would invite the operator
                // to do the same by hand. Only a connect failure (no connection was
                // established) or a request that could not be built is known not to
                // have left; those fall through to the plain error below.
                Err(e) if replay == ReplaySafety::ActOnce && !e.is_connect() && !e.is_builder() => {
                    warn!(%method, %url, ?e, "acting request failed in flight; not retried");
                    let why = if e.is_timeout() {
                        "the request timed out after it was sent"
                    } else {
                        "the connection failed while the request was in flight"
                    };
                    return Err(anyhow::Error::new(e).context(OutcomeUnknown(why.into())));
                }
                // The same ambiguity on a cursor page: the server may have advanced
                // the scan before the response was lost, and re-sending its name
                // would be answered with the page after this one.
                Err(e)
                    if replay == ReplaySafety::CursorPage && !e.is_connect() && !e.is_builder() =>
                {
                    warn!(%method, %url, ?e, "cursor page lost in flight");
                    let why = if e.is_timeout() {
                        "the cursor page timed out after it was sent"
                    } else {
                        "the connection failed while the cursor page was in flight"
                    };
                    return Err(anyhow::Error::new(e).context(CursorReplayUnsafe {
                        why: why.into(),
                        served: false,
                    }));
                }
                // A connect failure is raised before a request is written (connector,
                // pool checkout, TLS, proxy), so replaying it can't double-execute or
                // move a cursor. Actions still never take this arm, as a defensive
                // choice: that guarantee rests on reqwest's internal classification,
                // not on anything this client can observe, and we won't re-dispatch
                // an action on a maybe. A cursor page does take it: a misclassified
                // failure would cost rows the end-of-scan count check logs, against a
                // whole query failed on every refused connection.
                Err(e)
                    if e.is_connect()
                        && *attempt < MAX_RETRIES
                        && replay != ReplaySafety::ActOnce =>
                {
                    *attempt += 1;
                    warn!(?e, attempt = *attempt, "connect failed, retrying");
                    wait_before_retry(backoff(*attempt)).await;
                    continue;
                }
                Err(e) => return Err(e).context("http send"),
            };

            let status = resp.status();
            let retry_after = retry_after_secs(&resp);
            // A rate limit applies to every request this client sends, so it
            // becomes the shared pause, which the top of the loop waits out for
            // this request and every other one alike. Set on every 429, the last
            // attempt's included: this request gives up, but the limit it reports
            // still holds for the siblings that would otherwise keep sending.
            if status == StatusCode::TOO_MANY_REQUESTS {
                let delay = rate_limit_delay(retry_after) + rate_limit_jitter();
                warn!(%method, %url, %status, attempt = *attempt, ?delay, "rate limited; pausing every request");
                self.pause_until(Instant::now() + delay);
            }
            match retry_for(status, replay, *attempt, retry_after) {
                Retry::Wait(_) if status == StatusCode::TOO_MANY_REQUESTS => {
                    *attempt += 1;
                    continue;
                }
                Retry::Wait(delay) => {
                    *attempt += 1;
                    warn!(%method, %url, %status, attempt = *attempt, ?delay, "retrying");
                    wait_before_retry(delay).await;
                    continue;
                }
                Retry::Reauth => {
                    // The token was rejected server-side. Staleness is time-based,
                    // so invalidate the cached token to force access_token() to
                    // refresh on the next attempt instead of resending the same
                    // dead token.
                    //
                    // Named explicitly: a query fans out many concurrent requests,
                    // so this 401 may be answering a token that a sibling's refresh
                    // has already replaced. Only the token *this* request actually
                    // sent is invalidated, so a burst of lagging 401s can't chain
                    // into a run of redundant grants.
                    self.auth.invalidate_access_token(&token);
                    *attempt += 1;
                    continue;
                }
                Retry::No => {}
            }

            if !status.is_success() {
                let failure = |text: &str| HttpFailure {
                    status,
                    message: format!("{method} {url} failed ({status}): {text}"),
                };
                if let Some(hint) = redirect_hint(&resp) {
                    warn!(%method, %url, %status, "redirect not followed");
                    return Err(failure(&hint).into());
                }
                let text = truncate_body(&resp.text().await.unwrap_or_default());
                warn!(%method, %url, %status, body = %text, "http error");
                // See `retry_for`: a 5xx on an acting POST is not a rejection but an
                // unknown outcome, so it is polled rather than reported failed. A 4xx
                // is NinjaOne refusing the request and stays a plain error.
                if status.is_server_error() && replay == ReplaySafety::ActOnce {
                    return Err(anyhow::Error::new(OutcomeUnknown(format!(
                        "NinjaOne answered {status} to {method} {url}: {text}"
                    ))));
                }
                // Likewise a gateway may fail a cursor page after the backend has
                // moved the scan on, so the pagination loop decides what to do.
                if status.is_server_error() && replay == ReplaySafety::CursorPage {
                    return Err(anyhow::Error::new(CursorReplayUnsafe {
                        why: format!("NinjaOne answered {status} to {method} {url}: {text}"),
                        served: false,
                    }));
                }
                // A cursor NinjaOne refuses is a broken scan, not a bad request:
                // the pagination loop starts the scan over.
                if status == StatusCode::BAD_REQUEST && replay == ReplaySafety::CursorPage {
                    return Err(anyhow::Error::new(failure(&text)).context(CursorRefused));
                }
                return Err(failure(&text).into());
            }
            return Ok(resp);
        }
    }

    /// Single-shot GET for the endpoints that return one object rather than a
    /// paginated collection (`/device/{id}/scripting/options`, `/automation/scripts`).
    async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T> {
        let raw = self
            .request_raw(Method::GET, path, query, None, ReplaySafety::Idempotent)
            .await?;
        serde_json::from_value(raw).context("deserialize response body")
    }

    /// Single-shot GET whose body `parse` decodes on the blocking pool, typically
    /// into rows read one by one through [`lenient_rows`].
    ///
    /// `/jobs` and `/activities` came through [`Self::get_json`] as one `Value` tree,
    /// with every key and string of every record allocated and then walked again per
    /// row to build it, all inline on a tokio worker. `/jobs` is the whole tenant's
    /// running jobs, each carrying a full node record, re-read every 30 s and at its
    /// largest during a patch window, exactly when the operator is watching it.
    async fn get_decoded<T: Send + 'static>(
        &self,
        path: &str,
        query: &[(&str, String)],
        parse: fn(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let body = self
            .fetch(Method::GET, path, query, None, ReplaySafety::Idempotent)
            .await?
            .bytes;
        tokio::task::spawn_blocking(move || parse(&body))
            .await
            .context("decode task failed")?
    }

    /// POST to an endpoint whose success is a bare `204 No Content` — the patch
    /// scan/apply family. Never replayed on timeout ([`ReplaySafety::ActOnce`]).
    async fn post_action(&self, path: &str, body: Option<Value>) -> Result<()> {
        self.request_raw(Method::POST, path, &[], body, ReplaySafety::ActOnce)
            .await
            .map(|_| ())
    }

    /// POST that returns a body worth reading (`/device/{id}/script/run`). Never
    /// replayed on timeout ([`ReplaySafety::ActOnce`]).
    async fn post_json(&self, path: &str, body: Value) -> Result<Value> {
        self.request_raw(Method::POST, path, &[], Some(body), ReplaySafety::ActOnce)
            .await
    }
}

/// What to do about a response status before its body is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Retry {
    /// Give up retrying; the caller reports success or the error status.
    No,
    /// Sleep this long, then re-issue the request.
    Wait(Duration),
    /// Force a token refresh and re-issue immediately.
    Reauth,
}

/// The retry policy, as a pure decision so it can be tested without a server.
///
/// The 5xx arm is the load-bearing part, and it is decided by [`ReplaySafety`]:
///
/// - **`Idempotent`** — a read that carries no server-side state (a single-shot
///   GET, an `after` page, the request that opens a cursor scan) is simply asked
///   for again; 5xx is by far the most common transient failure on a reporting
///   pull.
/// - **`ActOnce`** — not retried. A 5xx on an acting POST is exactly the ambiguity
///   this policy exists for: the gateway may have failed *after* the job reached
///   the device queue, so writes fail through to `JobState::Unknown` and are polled
///   rather than replayed.
/// - **`CursorPage`** — not retried either, for a different reason. NinjaOne keeps
///   the scan's position server-side, keyed by the cursor's stable name, so a
///   gateway that failed after the backend advanced would answer the replay with
///   the *next* page and a whole `pageSize` of rows would vanish. The caller fails
///   it with [`CursorReplayUnsafe`] and the pagination loop takes it from there.
///
/// 429 and 401 stay retryable for all three — the gateway rejected the request
/// before it could reach a device or move a cursor.
fn retry_for(
    status: StatusCode,
    replay: ReplaySafety,
    attempt: u8,
    retry_after: Option<u64>,
) -> Retry {
    if attempt >= MAX_RETRIES {
        return Retry::No;
    }
    match status {
        // The server tells us how long to wait; second-guessing it is how a client
        // turns a soft rate limit into a hard one. It is still capped: the value is
        // server-controlled, and one absurd header must not hang a dispatch.
        StatusCode::TOO_MANY_REQUESTS => Retry::Wait(rate_limit_delay(retry_after)),
        StatusCode::UNAUTHORIZED => Retry::Reauth,
        s if s.is_server_error() && replay == ReplaySafety::Idempotent => {
            Retry::Wait(backoff(attempt + 1))
        }
        _ => Retry::No,
    }
}

/// The `Retry-After` header in seconds, if the server sent a usable one.
fn retry_after_secs(resp: &reqwest::Response) -> Option<u64> {
    resp.headers()
        .get("Retry-After")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| parse_retry_after(s, jiff::Timestamp::now()))
}

/// A `Retry-After` value as seconds from `now`: either form RFC 9110 allows.
///
/// Only delay-seconds used to be read, so a server that sent the HTTP-date form
/// got the 5 s default whatever it asked for. The date is parsed as RFC 2822,
/// which covers the IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) servers send;
/// the gap is rounded up so the retry never lands early, a past date means "now",
/// and the result is clamped like the seconds form.
fn parse_retry_after(value: &str, now: jiff::Timestamp) -> Option<u64> {
    let value = value.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(secs);
    }
    let at = jiff::fmt::rfc2822::parse(value).ok()?.timestamp();
    let gap_ms = (at - now).as_millis().max(0) as u64;
    Some(gap_ms.div_ceil(1000).min(MAX_RETRY_AFTER_SECS))
}

/// The wait a 429 asks for: its `Retry-After`, 5 s without a usable one, capped.
fn rate_limit_delay(retry_after: Option<u64>) -> Duration {
    Duration::from_secs(retry_after.unwrap_or(5).min(MAX_RETRY_AFTER_SECS))
}

/// How long is left of a pause that ends at `until`, or `None` once it is over.
fn pause_remaining(until: Option<Instant>, now: Instant) -> Option<Duration> {
    until
        .and_then(|until| until.checked_duration_since(now))
        .filter(|left| !left.is_zero())
}

/// The random extra on a 429's wait, up to [`MAX_RATE_LIMIT_JITTER_MS`].
fn rate_limit_jitter() -> Duration {
    Duration::from_millis(crate::random::below_or_equal(MAX_RATE_LIMIT_JITTER_MS))
}

/// Reads a successful response into a `Value`.
///
/// NinjaOne is inconsistent about what a success body looks like: `204` and an
/// empty body both mean "nothing to report", and some endpoints return JSON
/// without a JSON content type. See [`parse_text_body`] for a body that is not
/// labelled JSON. A blank body is `Null` whatever its label: one labelled JSON used
/// to fail as "EOF while parsing", which on an acting POST read as an unknown
/// outcome for a request NinjaOne had simply accepted.
fn decode_response(fetched: &Fetched) -> Result<Value> {
    if fetched.status == StatusCode::NO_CONTENT {
        return Ok(Value::Null);
    }
    let text = String::from_utf8_lossy(&fetched.bytes);
    if fetched.content_type.contains("application/json") {
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        return serde_json::from_str(&text)
            .context("decode json body")
            .context(UnreadBody);
    }
    parse_text_body(&text).context(UnreadBody)
}

/// A success body without a JSON content type: JSON if it parses, nothing if it is
/// blank, a bare token kept as a string, and otherwise an error quoting at most
/// [`truncate_body`] of it.
///
/// Anything that did not parse used to be kept whole as a `Value::String`. A proxy's
/// sign-in page answering 200 then reached the toast and the log in full, through
/// serde's "invalid type: string …" or a shape error's `{other}`, past the cap every
/// other server text goes through, and on `script/run` it became the job's series
/// uid. A short token without spaces or markup is still kept, because some tenants
/// answer `script/run` with the bare activity-series uid (`parse_dispatch_response`).
fn parse_text_body(text: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    if let Ok(value) = serde_json::from_str(text) {
        return Ok(value);
    }
    let token = text.trim();
    if token.len() <= MAX_BARE_TOKEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Ok(Value::String(token.to_string()));
    }
    bail!("the response was not JSON: {}", truncate_body(text))
}

/// Decodes each element of a JSON array on its own and keeps those that are a `T`,
/// so one malformed record cannot hide the rest. The elements arrive as borrowed
/// [`RawValue`](serde_json::value::RawValue)s — the array is scanned, not built into
/// a tree — and each is parsed once, straight into its final type.
fn lenient_rows<T: DeserializeOwned>(rows: Vec<&serde_json::value::RawValue>) -> Vec<T> {
    let total = rows.len();
    let mut first_error = None;
    let kept: Vec<T> = rows
        .into_iter()
        .filter_map(|row| match serde_json::from_str(row.get()) {
            Ok(row) => Some(row),
            Err(err) => {
                first_error.get_or_insert(err);
                None
            }
        })
        .collect();
    // One line, not one per row. Silent, a vendor change to a single field type
    // dropped every row and each dispatched job then resolved by timeout with
    // nothing in the log to say why.
    if let Some(err) = first_error {
        warn!(
            dropped = total - kept.len(),
            total,
            %err,
            "rows that did not decode were dropped"
        );
    }
    kept
}

/// Exponential backoff for a retryable *transport* or 5xx failure: 2s, 4s, 8s,
/// each stretched by up to [`MAX_BACKOFF_JITTER`] so concurrent legs that failed
/// together do not retry together.
///
/// Deliberately not used for 429 — there the server tells us how long to wait via
/// `Retry-After`, and second-guessing it is how a client turns a soft rate limit
/// into a hard one.
fn backoff(attempt: u8) -> Duration {
    jittered_backoff(attempt, crate::random::fraction() * MAX_BACKOFF_JITTER)
}

/// [`backoff`] with its random fraction supplied, so the curve is testable.
fn jittered_backoff(attempt: u8, jitter: f64) -> Duration {
    Duration::from_secs(2u64.pow(attempt as u32)).mul_f64(1.0 + jitter)
}

/// Sleeps before asking again after a failed request or a restarted scan. Tests wait
/// a fiftieth of it: they check that the request is repeated, and [`jittered_backoff`]
/// is what pins the curve. A 429's pause never comes through here, because its tests
/// measure it.
async fn wait_before_retry(delay: Duration) {
    #[cfg(test)]
    let delay = delay / 50;
    tokio::time::sleep(delay).await;
}

/// The `df` (device filter) query parameter, or none at all. An empty filter is
/// omitted rather than sent blank: a `df=` with no value is not "no filter" to the
/// API. Shared by the device inventory and every patch feed so they cannot drift.
fn df_query(df: Option<&str>) -> Vec<(&'static str, String)> {
    match df {
        Some(f) if !f.is_empty() => vec![("df", f.to_string())],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
