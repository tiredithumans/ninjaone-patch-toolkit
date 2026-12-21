use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::sync::{
    Arc, Mutex, PoisonError, RwLock,
    atomic::{AtomicU64, Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};
use tracing::{debug, warn};

use crate::error::{redirect_hint, truncate_body};
use crate::settings::instance_url_problem;

/// Read-only scope, and the default. `offline_access` is required to receive a
/// refresh token so the operator does not re-authenticate hourly.
const SCOPE_READ_ONLY: &str = "monitoring offline_access";
/// `management` is what the device *action* endpoints require (patch scan/apply,
/// reboot, script run). Requested only once the operator enables patch actions in
/// Settings, so a reporting-only install never widens its grant.
const SCOPE_WITH_ACTIONS: &str = "monitoring management offline_access";
/// The scope token that distinguishes a write-capable grant.
const MANAGEMENT_SCOPE: &str = "management";

/// Only the real backend names a service; the test backend is an in-process map.
#[cfg(not(test))]
const KEYRING_SERVICE: &str = "NinjaOnePatchToolkit";
/// Pre-tenant-scoping entry names. Still read once, by [`load_tenant_keyring`], so an
/// existing sign-in survives the upgrade; never written again.
const LEGACY_KEYRING_USER_SECRET: &str = "client_secret";
const LEGACY_KEYRING_USER_REFRESH: &str = "refresh_token";
/// Prefixes for the tenant-scoped entries — see [`tenant_entry`].
const KEYRING_SECRET_PREFIX: &str = "client_secret";
const KEYRING_REFRESH_PREFIX: &str = "refresh_token";
/// The entry listing every tenant refresh-token entry this install has written, so
/// [`AuthState::logout`] can delete them all — see [`index_refresh_entry`]. Not a
/// [`tenant_entry`] name (no `.` + hex), so it can never be listed in itself.
const KEYRING_REFRESH_INDEX: &str = "refresh_token_index";

/// Bounds applied to a token response's `expires_in` before it becomes a deadline.
///
/// The value is server-controlled and was used unchecked. A tiny one (or `0`, or a
/// negative) made every token stale on arrival, so every API call in a fan-out
/// queued behind the refresh lock for a grant of its own — a refresh storm against
/// the token endpoint. A huge one overflowed the deadline arithmetic, which
/// panics. A day is far past any lifetime NinjaOne issues; a minute is the least
/// that still lets a query's requests share one token.
const MIN_TOKEN_LIFETIME_SECS: i64 = 60;
const MAX_TOKEN_LIFETIME_SECS: i64 = 24 * 60 * 60;
/// How long before expiry a token is refreshed, so a request never leaves with a
/// token that expires in flight. Capped at half the lifetime: a fixed five minutes
/// is longer than a short-lived token lives at all.
const MAX_REFRESH_SKEW_SECS: i64 = 300;

/// How long a token that could not be refreshed yet is used before the refresh is
/// tried again — see [`AuthState::keep_current_token`].
const REFRESH_RETRY_SECS: i64 = 30;
/// The life a token must still have to be used without a refresh, so a request does
/// not leave with one that expires in flight.
const EXPIRY_MARGIN_SECS: i64 = 30;

/// A token response's `expires_in`, within the bounds above.
fn token_lifetime(expires_in: i64) -> i64 {
    expires_in.clamp(MIN_TOKEN_LIFETIME_SECS, MAX_TOKEN_LIFETIME_SECS)
}

/// When a token issued `now` with `expires_in` seconds of life should be refreshed.
fn refresh_deadline(now: Timestamp, expires_in: i64) -> Timestamp {
    let lifetime = token_lifetime(expires_in);
    let skew = (lifetime / 2).min(MAX_REFRESH_SKEW_SECS);
    now + SignedDuration::from_secs(lifetime - skew)
}

/// The scope to request at sign-in. Split out so the choice is testable without
/// standing up an authorize flow.
fn scope_for(actions_enabled: bool) -> &'static str {
    if actions_enabled {
        SCOPE_WITH_ACTIONS
    } else {
        SCOPE_READ_ONLY
    }
}

/// Whether a granted-scope string carries `management`. Matched on whitespace-
/// separated tokens so a scope like `management_readonly` can't false-positive.
fn scope_grants_management(scope: &str) -> bool {
    scope
        .split_whitespace()
        .any(|s| s.eq_ignore_ascii_case(MANAGEMENT_SCOPE))
}

/// Best-effort read of the `scope`/`scp` claim from a JWT access token.
///
/// The refresh grant does **not** echo `scope` on every tenant, so when the token
/// response omits it this recovers the granted scope from the token itself. The
/// signature is deliberately not verified — this is a UI affordance for deciding
/// whether to prompt for re-consent, never an authorization decision (the server
/// is the authority, and a missing scope surfaces as a 403 regardless). An opaque
/// (non-JWT) token simply yields `None`.
fn scope_claim_from_jwt(access_token: &str) -> Option<String> {
    let payload = access_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    for key in ["scope", "scp"] {
        match claims.get(key) {
            Some(serde_json::Value::String(s)) if !s.is_empty() => return Some(s.clone()),
            // Some issuers emit scopes as an array.
            Some(serde_json::Value::Array(items)) => {
                let joined = items
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !joined.is_empty() {
                    return Some(joined);
                }
            }
            _ => {}
        }
    }
    None
}
/// The tenant a grant was *started* under, sampled before the network call and
/// re-checked before the tokens are stored.
///
/// `AuthState` had the same write-time-stamping hazard `state.rs` solved with
/// `QueryToken`: `store_tokens_blocking` resolved the keyring entry name by reading
/// the *current* `base_url`/`client_id`, but a refresh takes a round trip and an
/// interactive sign-in takes up to three minutes. An operator who changed instance
/// in Settings during that window had tenant A's refresh token written under tenant
/// B's entry name — and then handed to tenant B's API host on the next call.
///
/// The API client also stamps every request with one: the URL is built from the
/// stamp's host, and [`AuthState::access_token_for`] hands out a token only while
/// that host is still the configured tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TenantStamp {
    base_url: String,
    client_id: Option<String>,
}

impl TenantStamp {
    /// The instance host this tenant's requests and grants go to.
    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    /// This tenant's keyring entry for `prefix`. Derived from the stamp rather than
    /// from whatever is configured *now*, so a grant that outlived a tenant switch
    /// still files (or deletes) its credential under the tenant that issued it.
    fn entry(&self, prefix: &str) -> String {
        tenant_entry(prefix, &self.base_url, self.client_id.as_deref())
    }
}

/// A [`TenantStamp`] plus the session generation the grant started in.
///
/// The tenant alone could not tell a sign-out apart from "nothing happened": a
/// refresh already in flight when the operator signed out carried the same tenant,
/// so it stored its tokens — in memory *and* in the keyring — straight after
/// `logout` had deleted them, silently undoing the sign-out. `logout` bumps the
/// generation, and so does a completed interactive sign-in, so a grant begun before
/// either can neither store nor delete anything after it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GrantStamp {
    tenant: TenantStamp,
    session: u64,
}

/// Everything a refresh needs, read in one lock acquisition so the host, client id,
/// secret and refresh token cannot come from two different tenants.
struct RefreshGrant {
    stamp: GrantStamp,
    client_id: String,
    client_secret: ClientSecret,
    /// The in-memory refresh token, when this session already has one.
    refresh_token: Option<String>,
}

/// The client secret as this process knows it.
///
/// A keyring fault reading it used to become "no secret" for the rest of the
/// process (`unwrap_or_default`), error dropped and never re-read: a keychain that
/// was locked at launch and unlocked a minute later still refreshed and signed in
/// as a public client, which a Web (confidential) client's token endpoint refuses.
/// Kept apart from "absent", the fault is logged and the secret re-read on the
/// blocking path just before it is next needed.
#[derive(Clone)]
enum ClientSecret {
    /// Read from the keyring or set in Settings; `None` is a Native client's.
    Known(Option<String>),
    /// The keyring could not be read; never sent as "no secret".
    Unreadable,
}

impl ClientSecret {
    /// This tenant's secret from the keyring, a fault logged rather than dropped.
    /// **Blocking** keyring I/O.
    fn read(base_url: &str, client_id: Option<&str>) -> Self {
        match load_tenant_secret(base_url, client_id) {
            Ok(secret) => Self::Known(secret),
            Err(e) => {
                warn!(error = %e, "could not read the client secret from the OS keyring; will retry");
                Self::Unreadable
            }
        }
    }
}

/// A request's tenant was switched away while it was waiting — out a backoff, a
/// 429, or the refresh lock — so no token was handed out for it.
///
/// Its URL still names the host it was built for, and the token now current
/// belongs to the tenant switched to: sending one to the other would leak tenant
/// B's bearer token to host A, and A's 401 would then invalidate B's live token.
/// The request is abandoned instead, unsent, with nothing invalidated. Test with
/// [`is_tenant_moved`], which sees through any `.context()` layered on top.
#[derive(Debug)]
pub struct TenantMoved;

impl std::fmt::Display for TenantMoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "not sent: the NinjaOne instance or client ID changed while the request was waiting",
        )
    }
}

impl std::error::Error for TenantMoved {}

/// Whether `err` (or anything it wraps) is a [`TenantMoved`].
pub fn is_tenant_moved(err: &anyhow::Error) -> bool {
    err.downcast_ref::<TenantMoved>().is_some()
}

/// The last refresh that failed transiently, kept under `refresh_lock` so the
/// callers queued behind it can share its outcome — see [`AuthState::access_token`].
struct RefreshFailure {
    stamp: GrantStamp,
    message: String,
}

#[derive(Clone)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// When to refresh: the server-stated expiry less a skew — see
    /// [`refresh_deadline`].
    pub refresh_at: Timestamp,
    /// When the token itself expires. Past `refresh_at` but short of this it still
    /// works, which is what a refresh that failed transiently falls back on.
    pub expires_at: Timestamp,
    /// Scope the authorization server actually granted, from the token response's
    /// `scope` field (RFC 6749 §5.1) or, failing that, the access token's own
    /// claim. `None` means "unknowable from this token" — which is not the same as
    /// "read-only", and the UI words the two differently.
    pub granted_scope: Option<String>,
}

/// Hand-written so a `{:?}` anywhere — a `tracing` field, a test failure, a future
/// `dbg!` — can never print a bearer or refresh token.
impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("refresh_at", &self.refresh_at)
            .field("expires_at", &self.expires_at)
            .field("granted_scope", &self.granted_scope)
            .finish()
    }
}

impl TokenSet {
    /// True once the token is past its refresh deadline.
    pub fn is_stale(&self) -> bool {
        Timestamp::now() >= self.refresh_at
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    expires_in: i64,
    /// RFC 6749 §5.1. Present on most refresh responses, which is what lets a
    /// stale read-only grant heal itself into a correct `write_enabled` readout
    /// without an interactive round trip.
    #[serde(default)]
    scope: Option<String>,
}

/// Redacting, for the same reason as [`TokenSet`]'s.
impl std::fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenResponse")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish()
    }
}

/// Whether a failed refresh response means the *grant itself* is dead, i.e. the
/// stored refresh token can never work again and clearing it is correct.
///
/// Only `invalid_grant` (RFC 6749 §5.2) says that. A 429, a 5xx, a proxy's HTML
/// error page, or a connect failure all mean "ask again later" — clearing on
/// those turned a network blip into a forced interactive sign-in, and combined
/// with a concurrent refresh it let the loser of a race erase the credential the
/// winner had just stored. Anything unparseable is treated as *not* dead: a
/// spurious re-login is a much worse failure than one extra doomed retry.
fn refresh_grant_is_dead(status: reqwest::StatusCode, body: &str) -> bool {
    // RFC 6749 §5.2 returns 400 for `invalid_grant` (401 for the client-auth
    // variants). Deliberately NOT "any 4xx": 429 is a retry-later status, and a
    // rate limit must never cost the operator their credential.
    if !matches!(
        status,
        reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::UNAUTHORIZED
    ) {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(|v| v.as_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("invalid_grant"))
}

/// How a refresh failed. Only a transient failure is shared with the callers
/// queued behind it: a dead grant has already cleared the credential, so they find
/// nothing to refresh and report "not authenticated" exactly as before.
enum RefreshError {
    /// The network, a timeout, a non-2xx that is not `invalid_grant`, or a refused
    /// token another copy of the app has already replaced in the keyring.
    Transient(anyhow::Error),
    Other(anyhow::Error),
}

impl From<anyhow::Error> for RefreshError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

/// Shared auth state used by the API client and the Tauri commands.
#[derive(Clone)]
pub struct AuthState {
    inner: Arc<RwLock<Inner>>,
    http: reqwest::Client,
    /// Serializes the refresh grant, and holds the last shared failure — a
    /// transient one from the token endpoint, or a keyring read that could not
    /// produce the grant — so callers that queued behind it return it instead of
    /// POSTing (or reading the keyring) again. See `access_token`.
    refresh_lock: Arc<tokio::sync::Mutex<Option<RefreshFailure>>>,
    /// Counts the failures recorded under `refresh_lock`. Readable
    /// without the lock, so a caller can note it *before* queueing and tell
    /// afterwards whether an attempt failed while it waited.
    refresh_failures: Arc<AtomicU64>,
    /// Held for the duration of an interactive sign-in, so a second one is refused
    /// with an explanation instead of failing at `bind` with "Is another instance of
    /// this app running?" — which blames the wrong thing, since the port is in fact
    /// held by *this* process's own in-flight flow.
    login_gate: Arc<tokio::sync::Mutex<()>>,
    /// Pairs each in-memory change to the credential with its keyring write, so
    /// [`Self::store_tokens_blocking`] and [`Self::logout`] cannot interleave: a store
    /// that passed its session check before a sign-out must not write the keyring
    /// after the sign-out deleted it. Taken only on blocking threads, and never
    /// while holding `inner`.
    persist_lock: Arc<Mutex<()>>,
    /// The keyring entry naming every tenant's saved refresh token — see
    /// [`index_refresh_entry`]. [`KEYRING_REFRESH_INDEX`] outside tests.
    refresh_index: &'static str,
}

/// [`KEYRING_REFRESH_INDEX`], the one index an install keeps.
#[cfg(not(test))]
fn refresh_index_entry() -> &'static str {
    KEYRING_REFRESH_INDEX
}

/// A fresh index per test `AuthState`. The tests share one in-process keyring and
/// run in parallel, so with one index a test's sign-out deleted the refresh tokens
/// every other test had just saved and was about to assert on.
#[cfg(test)]
fn refresh_index_entry() -> &'static str {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    Box::leak(format!("{KEYRING_REFRESH_INDEX}.test-{n}").into_boxed_str())
}

struct Inner {
    base_url: String,
    callback_port: u16,
    client_id: Option<String>,
    /// Optional: a NinjaOne *Native* app registration is a public client with no
    /// secret (pure PKCE). A *Web* app registration is confidential and supplies one.
    client_secret: ClientSecret,
    tokens: Option<TokenSet>,
    /// Whether the next interactive sign-in should ask for `management`. Mirrors
    /// `settings.actions.enabled`; it does not describe the *current* grant.
    request_management: bool,
    /// Session generation — see [`GrantStamp`].
    session: u64,
}

impl Inner {
    fn tenant(&self) -> TenantStamp {
        TenantStamp {
            base_url: self.base_url.clone(),
            client_id: self.client_id.clone(),
        }
    }

    fn grant_stamp(&self) -> GrantStamp {
        GrantStamp {
            tenant: self.tenant(),
            session: self.session,
        }
    }
}

impl AuthState {
    pub fn new(
        http: reqwest::Client,
        base_url: String,
        callback_port: u16,
        client_id: Option<String>,
        request_management: bool,
    ) -> Self {
        let client_secret = ClientSecret::read(&base_url, client_id.as_deref());
        Self {
            inner: Arc::new(RwLock::new(Inner {
                base_url,
                callback_port,
                client_id,
                client_secret,
                tokens: None,
                request_management,
                session: 0,
            })),
            http,
            refresh_lock: Arc::new(tokio::sync::Mutex::new(None)),
            refresh_failures: Arc::new(AtomicU64::new(0)),
            login_gate: Arc::new(tokio::sync::Mutex::new(())),
            persist_lock: Arc::new(Mutex::new(())),
            refresh_index: refresh_index_entry(),
        }
    }

    /// The tenant currently configured, for stamping a grant that is about to start
    /// or a request whose URL is about to be built.
    pub(crate) fn tenant_stamp(&self) -> TenantStamp {
        self.inner
            .read()
            .map(|g| g.tenant())
            .unwrap_or_else(|p| p.into_inner().tenant())
    }

    /// The tenant and session a grant is about to start under.
    fn grant_stamp(&self) -> GrantStamp {
        self.inner
            .read()
            .map(|g| g.grant_stamp())
            .unwrap_or_else(|p| p.into_inner().grant_stamp())
    }

    /// Keyring entry holding the client secret for the currently configured tenant.
    fn secret_entry(&self) -> String {
        self.tenant_stamp().entry(KEYRING_SECRET_PREFIX)
    }

    pub fn base_url(&self) -> String {
        self.inner
            .read()
            .map(|g| g.base_url.clone())
            .unwrap_or_default()
    }

    pub fn client_id(&self) -> Option<String> {
        self.inner.read().ok()?.client_id.clone()
    }

    pub fn has_client_secret(&self) -> bool {
        self.inner
            .read()
            .map(|g| matches!(g.client_secret, ClientSecret::Known(Some(_))))
            .unwrap_or(false)
    }

    /// Applies non-secret connection settings (instance URL, client ID, callback
    /// port, and whether to request `management`). Persisting these to
    /// `settings.json` is the caller's responsibility. Returns whether the *tenant*
    /// changed, so the caller can drop the caches keyed by it.
    ///
    /// A tenant switch drops the in-memory grant, and this is load-bearing rather
    /// than tidiness. Left in place, `is_authenticated()` stayed true across the
    /// switch, `access_token()` handed the previous tenant's token to the new host,
    /// and the resulting 401 drove a refresh that POSTed the old `refresh_token` to
    /// the **new** `/ws/oauth/token` with the **new** `client_id`. That is a textbook
    /// `invalid_grant` — the one arm that deletes the stored credential — so merely
    /// pointing the app at another instance destroyed the sign-in of the instance you
    /// came from. The keyring entries are tenant-scoped, so the previous tenant's
    /// refresh token stays on disk under its own name and switching back finds it.
    ///
    /// Clearing here rather than in the caller keeps it atomic with the change that
    /// invalidates it: the old value cannot be observed under the new tenant, and no
    /// future caller can forget the pairing.
    pub fn apply_settings(
        &self,
        base_url: String,
        client_id: Option<String>,
        callback_port: u16,
        request_management: bool,
    ) -> bool {
        // Whether this is a tenant change is decided under a *read* lock, so the
        // keyring lookup below happens with no lock held at all. It used to run
        // inside the write guard — a synchronous Keychain / Credential Manager /
        // D-Bus round trip while every concurrent `access_token()` caller was queued
        // behind the same lock, on a tokio worker. A slow or absent Secret Service
        // turned one settings save into a stall across every in-flight request.
        let Ok(current) = self.inner.read().map(|g| g.tenant()) else {
            return false;
        };
        let tenant_changed = current.base_url != base_url || current.client_id != client_id;

        // The secret is per-tenant, so re-read it for the tenant now in effect
        // instead of carrying the previous one's over. Done before the write lock is
        // taken; nothing else can be mid-`apply_settings` (the caller holds the
        // settings write gate), so re-reading here cannot race a competing switch.
        // This is a synchronous keyring read: callers run it on a blocking thread.
        let fresh_secret =
            tenant_changed.then(|| ClientSecret::read(&base_url, client_id.as_deref()));

        let Ok(mut inner) = self.inner.write() else {
            return false;
        };
        inner.base_url = base_url;
        inner.client_id = client_id;
        inner.callback_port = callback_port;
        inner.request_management = request_management;
        if let Some(secret) = fresh_secret {
            inner.tokens = None;
            inner.client_secret = secret;
        }
        tenant_changed
    }

    /// Whether the *current* grant carries the `management` scope.
    ///
    /// `Some(true)` — writes are permitted. `Some(false)` — the grant demonstrably
    /// lacks it, so re-consent is required (the common case for an install that
    /// signed in before actions existed: the refresh grant never re-sends `scope`,
    /// so the old narrow grant persists silently). `None` — the token carries no
    /// readable scope, treated as not-granted for gating but worded differently so
    /// the operator isn't told their consent was wrong when we simply can't tell.
    ///
    /// A poisoned lock and an absent token set also read as `None`, which is
    /// correct for both: neither lets us observe the grant. That is not a
    /// conflation the callers can be hurt by — `action_blocked_reason` checks
    /// `authenticated` before it ever looks at the grant, so the "couldn't confirm"
    /// wording cannot reach a signed-out operator, and `require_actions_enabled`
    /// denies the action on `None` either way.
    pub fn management_grant(&self) -> Option<bool> {
        let scope = self
            .inner
            .read()
            .ok()?
            .tokens
            .as_ref()?
            .granted_scope
            .clone()?;
        Some(scope_grants_management(&scope))
    }

    /// Stores (or, with `None`, deletes) this tenant's client secret. **Blocking**
    /// keyring I/O — call it from a blocking thread.
    pub fn set_client_secret(&self, secret: Option<String>) -> Result<()> {
        let entry = self.secret_entry();
        match &secret {
            Some(s) => save_keyring(&entry, s)?,
            None => delete_keyring(&entry)?,
        }
        self.inner
            .write()
            .map_err(|_| anyhow!("auth state poisoned"))?
            .client_secret = ClientSecret::Known(secret);
        Ok(())
    }

    pub fn is_authenticated(&self) -> bool {
        self.inner
            .read()
            .map(|g| g.tokens.as_ref().is_some_and(|t| !t.is_stale()))
            .unwrap_or(false)
    }

    /// Whether this process has a usable session, reusing a saved sign-in if it
    /// has to.
    ///
    /// The access token is in-memory only, so on every launch `is_authenticated()`
    /// read false — even with a perfectly good refresh token in the keyring. The
    /// status the UI starts from said "signed out", the lookups were never loaded,
    /// and Sign in ran the full browser flow for a grant the app already held. This
    /// tries the saved credential silently first. Any failure — none saved, a dead
    /// grant, a keyring fault, the network — reads as "not signed in" rather than an
    /// error: it is a status probe, and the interactive flow remains the remedy.
    pub async fn restore_session(&self) -> bool {
        if self.is_authenticated() {
            return true;
        }
        match self.access_token().await {
            Ok(_) => true,
            Err(e) => {
                debug!(error = %e, "no saved sign-in could be reused");
                false
            }
        }
    }

    /// Returns a valid access token, refreshing if needed. Does NOT start an
    /// interactive login — the UI layer decides when to prompt.
    ///
    /// The refresh is single-flight. A query fans out many concurrent API calls
    /// (the whole-fleet device and current-patch fetches are deliberately
    /// parallel), and each one calls this before its request. Without the lock
    /// they all observe the same stale token and each POSTs the same
    /// `refresh_token`: last-writer-wins on both the keyring and the in-memory
    /// set, and under refresh-token rotation every loser presents an
    /// already-consumed token and gets `invalid_grant` back — which used to
    /// delete the credential the winner had just stored.
    ///
    /// A *failed* refresh is shared the same way. Only a success used to
    /// short-circuit the queue, so after a 429, a 5xx or a timeout every waiter
    /// POSTed again in turn — a fan-out piling serial retries onto a rate limit.
    /// A caller that queued while an attempt for the same grant failed now
    /// returns that failure; one that arrives afterwards still tries afresh, so
    /// there is no cooldown to outlast a blip.
    ///
    /// Neither applies while the current token still works: a refresh that fails
    /// transiently before it expires leaves it in use ([`Self::keep_current_token`]).
    ///
    /// Dropping the returned future does not drop a refresh it has started: see
    /// `token_for`.
    pub async fn access_token(&self) -> Result<String> {
        self.token_for(None).await
    }

    /// [`Self::access_token`], but only while `tenant` is still the configured one;
    /// otherwise [`TenantMoved`], without refreshing anything.
    ///
    /// The API client builds a request's URL once and asks for a token on every
    /// attempt, and a tenant switch (`apply_settings`) can land between the two —
    /// during a backoff or a 429 wait. Plain `access_token` would then refresh for
    /// the tenant switched *to* and hand its token to the old host. Both checks sit
    /// where they cannot race the switch: the fresh path compares the tenant under
    /// the same read lock that reads the token, and the refresh path compares the
    /// grant's stamp — read in one acquisition with the credential it would POST —
    /// before anything leaves.
    pub async fn access_token_for(&self, tenant: &TenantStamp) -> Result<String> {
        self.token_for(Some(tenant)).await
    }

    async fn token_for(&self, tenant: Option<&TenantStamp>) -> Result<String> {
        if let Some(token) = self.fresh_access_token(tenant)? {
            return Ok(token);
        }

        let failures_before = self.refresh_failures.load(Ordering::Acquire);
        let mut last_failure = Arc::clone(&self.refresh_lock).lock_owned().await;

        // Re-check under the lock: whoever held it before us may have already
        // refreshed, in which case this call is a cache hit rather than a
        // second grant.
        if let Some(token) = self.fresh_access_token(tenant)? {
            return Ok(token);
        }

        let mut grant = self.refresh_grant()?;
        // Before the shared-failure check and the POST: a grant for another tenant
        // is neither this caller's failure to share nor its token to fetch.
        if tenant.is_some_and(|want| *want != grant.stamp.tenant) {
            return Err(anyhow::Error::new(TenantMoved));
        }
        // Scoped to the grant: a failure from before a sign-out, a new sign-in or
        // a tenant switch says nothing about the credential now in effect.
        if self.refresh_failures.load(Ordering::Acquire) != failures_before
            && let Some(failure) = last_failure.as_ref()
            && failure.stamp == grant.stamp
        {
            bail!("{}", failure.message);
        }
        // A secret the keyring could not produce is read again now, and a refresh
        // never goes out without it: sent as a public client, a Web client's grant
        // is refused, and nothing about that may cost the saved sign-in.
        if matches!(grant.client_secret, ClientSecret::Unreadable) {
            match self.reload_secret(&grant.stamp).await {
                Ok(secret) => grant.client_secret = ClientSecret::Known(secret),
                Err(e) => return self.share_failure(&mut last_failure, &grant.stamp, e),
            }
        }
        let refresh_token = match grant.refresh_token.take() {
            Some(token) => token,
            None => match self.load_saved_refresh(&grant.stamp).await {
                Ok(token) => token,
                // Shared with the callers queued behind this one, exactly like a
                // transient refresh failure below. Returning before the record was
                // written meant a locked keychain, an absent Secret Service or a
                // plain "not signed in" was re-read once per queued request — each a
                // blocking keyring round trip, so one fault stalled a query's whole
                // fan-out N times over.
                Err(e) => return self.share_failure(&mut last_failure, &grant.stamp, e),
            },
        };
        // On a task of its own, which takes the lock with it: a caller can be dropped
        // at any await (a cancelled query, a health feed out of time), and once the
        // grant is POSTed the server has rotated the refresh token. A response lost
        // with the caller left the spent token to be presented next, and the
        // `invalid_grant` that earns deletes the saved sign-in.
        let this = self.clone();
        tokio::spawn(async move {
            let stamp = grant.stamp.clone();
            match this.refresh(grant, &refresh_token).await {
                Ok(token) => Ok(token),
                Err(RefreshError::Transient(e)) => {
                    this.share_failure(&mut last_failure, &stamp, e)
                }
                Err(RefreshError::Other(e)) => Err(e),
            }
        })
        .await
        .context("token refresh task failed")?
    }

    /// Records `e` as the failure of the grant `stamp` names, for the callers queued
    /// behind this one under `refresh_lock`, and hands it back — unless the current
    /// token still works, in which case that is the answer. Recorded either way: a
    /// queued caller that finds the token expired or refused by then has still waited
    /// on this failure.
    fn share_failure(
        &self,
        last_failure: &mut Option<RefreshFailure>,
        stamp: &GrantStamp,
        e: anyhow::Error,
    ) -> Result<String> {
        *last_failure = Some(RefreshFailure {
            stamp: stamp.clone(),
            message: format!("{e:#}"),
        });
        self.refresh_failures.fetch_add(1, Ordering::AcqRel);
        let Some(token) = self.keep_current_token(stamp) else {
            return Err(e);
        };
        // The outermost message only: the cause under an unreadable token body can
        // quote the body.
        warn!(error = %e, "could not refresh the sign-in yet; using the current access token");
        Ok(token)
    }

    /// The in-memory access token, if it outlives a refresh that just failed
    /// transiently, with its next refresh put off by [`REFRESH_RETRY_SECS`].
    ///
    /// A token is refreshed up to five minutes before it expires, and one 503 in that
    /// window used to fail a whole query whose token was still good. Moving
    /// `refresh_at` is what shares the answer: the callers queued on `refresh_lock`
    /// find the token fresh when they re-check, so the endpoint gets one POST per
    /// interval. `None` for a grant that is no longer current, and for a token that
    /// expired, or was refused with a 401 — [`Self::invalidate_access_token`] voids
    /// `expires_at`, and checking and moving under one write lock means it cannot land
    /// in between.
    fn keep_current_token(&self, stamp: &GrantStamp) -> Option<String> {
        let mut inner = self.inner.write().ok()?;
        if inner.grant_stamp() != *stamp {
            return None;
        }
        let tokens = inner.tokens.as_mut()?;
        let now = Timestamp::now();
        let usable_until = tokens.expires_at - SignedDuration::from_secs(EXPIRY_MARGIN_SECS);
        if now >= usable_until {
            return None;
        }
        tokens.refresh_at = (now + SignedDuration::from_secs(REFRESH_RETRY_SECS)).min(usable_until);
        Some(tokens.access_token.clone())
    }

    /// Re-reads the client secret of the tenant `stamp` names, on a blocking
    /// thread, after an earlier read failed ([`ClientSecret::Unreadable`]). A
    /// success is kept for the rest of the session — unless the tenant moved, or
    /// Settings stored a secret meanwhile — so a keychain unlocked after launch
    /// works without a restart.
    async fn reload_secret(&self, stamp: &GrantStamp) -> Result<Option<String>> {
        let this = self.clone();
        let tenant = stamp.tenant.clone();
        let loaded = tauri::async_runtime::spawn_blocking(move || {
            load_tenant_secret(&tenant.base_url, tenant.client_id.as_deref()).inspect(|secret| {
                if let Ok(mut inner) = this.inner.write()
                    && inner.tenant() == tenant
                    && matches!(inner.client_secret, ClientSecret::Unreadable)
                {
                    inner.client_secret = ClientSecret::Known(secret.clone());
                }
            })
        })
        .await
        .context("keyring read task failed")?;
        loaded.context(
            "could not read the client secret from the OS keyring; it may be locked. \
             Unlock it and try again",
        )
    }

    /// One consistent read of everything a refresh needs. Sampling the host, the
    /// client id and the secret in separate lock acquisitions let a tenant switch
    /// land between them and pair one tenant's refresh token with another's client.
    fn refresh_grant(&self) -> Result<RefreshGrant> {
        let inner = self
            .inner
            .read()
            .map_err(|_| anyhow!("auth state poisoned"))?;
        // No client id means no sign-in can exist yet. Bailing before the keyring
        // also keeps a pre-tenant-scoping credential from being adopted by the
        // placeholder "no client" tenant of a half-configured install.
        let client_id = inner
            .client_id
            .clone()
            .ok_or_else(|| anyhow!("not authenticated: no client ID configured"))?;
        // An instance `save_settings` would refuse can still arrive from
        // `settings.json`; it reads as not configured rather than being contacted.
        if let Some(problem) = instance_url_problem(&inner.base_url) {
            bail!("not authenticated: {problem}; correct the instance in Settings");
        }
        Ok(RefreshGrant {
            stamp: inner.grant_stamp(),
            client_id,
            client_secret: inner.client_secret.clone(),
            refresh_token: inner.tokens.as_ref().and_then(|t| t.refresh_token.clone()),
        })
    }

    /// Reads the saved refresh token of the tenant `stamp` names from the keyring on
    /// a blocking thread — this runs under `refresh_lock`, when every other
    /// `access_token()` caller is queued behind it.
    ///
    /// A keyring *fault* is not a signed-out install, and conflating them sent the
    /// operator to re-run a sign-in that could not have helped. `Ok(None)` is the
    /// genuinely-absent case; an error (locked keychain, no Secret Service running)
    /// says so, because the stored credential may well still be intact.
    async fn load_saved_refresh(&self, stamp: &GrantStamp) -> Result<String> {
        let this = self.clone();
        let stamp = stamp.clone();
        let loaded =
            tauri::async_runtime::spawn_blocking(move || this.load_saved_refresh_blocking(&stamp))
                .await
                .context("keyring read task failed")?;
        match loaded {
            Ok(Some(refresh)) => Ok(refresh),
            Ok(None) => bail!("not authenticated"),
            Err(e) => Err(e)
                .context("could not read the saved sign-in from the OS keyring; it may be locked"),
        }
    }

    /// [`Self::load_saved_refresh`]'s keyring half, under `persist_lock` like every
    /// other change to the saved credential — because this read can be one.
    ///
    /// Adopting the pre-tenant-scoping entry *writes* the tenant's, and a sign-out
    /// landing between that read and that write deleted the legacy entry only to
    /// have its token written straight back under the tenant's name. And a session
    /// that ended while this caller queued (a sign-out, or a new interactive sign-in)
    /// reads nothing: otherwise the read found the *new* sign-in's refresh token and
    /// POSTed it for a grant `store_tokens` then refused — under rotation, spending
    /// the new session's credential.
    fn load_saved_refresh_blocking(&self, stamp: &GrantStamp) -> Result<Option<String>> {
        let _persist = self
            .persist_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.grant_stamp().session != stamp.session {
            return Ok(None);
        }
        let tenant = &stamp.tenant;
        let index = self.refresh_index;
        let token = load_tenant_keyring(
            KEYRING_REFRESH_PREFIX,
            LEGACY_KEYRING_USER_REFRESH,
            &tenant.base_url,
            tenant.client_id.as_deref(),
            |entry, token| save_refresh_entry(index, entry, token),
        )?;
        // A token saved before the index existed is indexed once its tenant is
        // visited, so from then on a sign-out from any tenant removes it too.
        if token.is_some()
            && let Err(e) = index_refresh_entry(index, &tenant.entry(KEYRING_REFRESH_PREFIX))
        {
            warn!(error = %e, "could not record a saved sign-in for sign-out to remove");
        }
        Ok(token)
    }

    /// The cached access token, if one is present and not within the staleness
    /// skew. `None` means a refresh is needed. With `tenant`, a configured tenant
    /// other than it is [`TenantMoved`] — checked under the same lock as the token
    /// read, so `apply_settings` cannot swap the tenant between the two.
    fn fresh_access_token(&self, tenant: Option<&TenantStamp>) -> Result<Option<String>> {
        let inner = self
            .inner
            .read()
            .map_err(|_| anyhow!("auth state poisoned"))?;
        if let Some(want) = tenant
            && (inner.base_url != want.base_url || inner.client_id != want.client_id)
        {
            return Err(anyhow::Error::new(TenantMoved));
        }
        Ok(inner
            .tokens
            .as_ref()
            .filter(|t| !t.is_stale())
            .map(|t| t.access_token.clone()))
    }

    async fn refresh(
        &self,
        grant: RefreshGrant,
        refresh_token: &str,
    ) -> Result<String, RefreshError> {
        let RefreshGrant {
            stamp,
            client_id,
            client_secret,
            ..
        } = grant;
        let mut body = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh_token.to_string()),
            ("client_id", client_id),
        ];
        match client_secret {
            ClientSecret::Known(Some(secret)) => body.push(("client_secret", secret)),
            ClientSecret::Known(None) => {}
            // `token_for` re-reads it first. Refused here as well, before anything
            // is sent, so a keyring fault can never reach `refresh_grant_is_dead`
            // and cost the saved sign-in.
            ClientSecret::Unreadable => {
                return Err(RefreshError::Transient(anyhow!(
                    "the client secret could not be read from the OS keyring"
                )));
            }
        }

        let resp = self
            .http
            .post(format!("{}/ws/oauth/token", stamp.tenant.base_url))
            .form(&body)
            .send()
            .await
            .context("refresh token request failed")
            .map_err(RefreshError::Transient)?;

        if !resp.status().is_success() {
            let status = resp.status();
            // A redirect is never `invalid_grant`, so the credential stays put.
            if let Some(hint) = redirect_hint(&resp) {
                return Err(RefreshError::Transient(anyhow!(
                    "refresh failed ({status}): {hint}"
                )));
            }
            let raw = resp.text().await.unwrap_or_default();
            let text = truncate_body(&raw);
            // Only drop the stored credential when the server says the grant is
            // dead. A transient failure (429, 5xx, proxy error page) leaves it in
            // place so the next attempt can succeed without an interactive login.
            if refresh_grant_is_dead(status, &raw) {
                let this = self.clone();
                let rejected = refresh_token.to_string();
                let renewed_elsewhere = tauri::async_runtime::spawn_blocking(move || {
                    this.discard_dead_grant(&stamp, &rejected)
                })
                .await
                .context("keyring delete task failed")?;
                // Transient: the next call reads the newer token from the keyring.
                if renewed_elsewhere {
                    debug!(%status, "refresh grant was replaced by another copy of the app; keeping the saved one");
                    return Err(RefreshError::Transient(anyhow!(
                        "Another copy of this app renewed the NinjaOne sign-in. Try again."
                    )));
                }
                // Said for the operator: this text is the toast and the banner.
                debug!(%status, "refresh grant is dead; credential cleared");
                return Err(anyhow!(
                    "Your NinjaOne sign-in has expired. Sign in again to continue."
                )
                .into());
            }
            debug!(%status, "refresh failed transiently; keeping stored credential");
            return Err(RefreshError::Transient(anyhow!(
                "refresh failed ({status}): {text}"
            )));
        }

        // A 2xx whose body is not a token response is the server's fault, not the
        // grant's — and under rotation the token just presented is spent, so a
        // queued caller re-POSTing it would hit `invalid_grant` and clear the
        // credential. Shared with the queue like any other transient failure.
        let parsed: TokenResponse = resp
            .json()
            .await
            .map_err(|e| RefreshError::Transient(anyhow!(e).context("refresh token body")))?;
        let token_set = self.store_tokens(parsed, stamp, false).await?;
        Ok(token_set.access_token)
    }

    /// Clears a credential the server has declared dead — the one `stamp` names.
    ///
    /// It used to delete whichever tenant was configured when the response came
    /// back, so a refresh that outlived a tenant switch deleted the *new* tenant's
    /// sign-in over the old one's dead grant. It also ignored sign-outs: a refresh
    /// racing a sign-out and a fresh sign-in could delete the credential that
    /// sign-in had just saved. So: nothing at all once the session has moved on,
    /// the started tenant's keyring entry otherwise, and the in-memory tokens only
    /// if they still belong to that tenant.
    ///
    /// The keyring entry goes only while it still holds `rejected`, the token that was
    /// refused. A second copy of the app shares the keyring, and under rotation its
    /// refresh is what kills this copy's token: deleting the entry unread threw away
    /// the working sign-in it had just saved. Returns whether such a newer token is
    /// there. An entry that cannot be read is left alone.
    fn discard_dead_grant(&self, stamp: &GrantStamp, rejected: &str) -> bool {
        let _persist = self
            .persist_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let current = self.grant_stamp();
        if current.session != stamp.session {
            debug!("a dead refresh grant outlived its session; leaving the current one alone");
            return false;
        }
        if current.tenant == stamp.tenant {
            self.clear_tokens_locked();
        }
        let entry = stamp.tenant.entry(KEYRING_REFRESH_PREFIX);
        match load_keyring(&entry) {
            Ok(Some(saved)) if saved != rejected => return true,
            Ok(Some(_)) => {
                if let Err(e) = delete_keyring(&entry) {
                    warn!(error = %e, "could not delete a refresh token the server rejected");
                }
            }
            Ok(None) => {}
            Err(e) => {
                warn!(error = %e, "could not check the saved sign-in against the refresh token the server rejected; leaving it")
            }
        }
        false
    }

    /// [`Self::store_tokens_blocking`], moved off the async runtime.
    ///
    /// The keyring write inside it is a synchronous OS call — Keychain, Credential
    /// Manager, or a D-Bus round trip to the Secret Service — and it runs while
    /// `refresh_lock` is held, which is exactly when every other caller of
    /// `access_token()` is queued behind it. On a tokio worker that also blocked a
    /// thread the rest of the app needs; a Secret Service that is slow or absent
    /// turned one refresh into a stall across every concurrent fetch in the query.
    /// The lock is still held across this await, which is correct — the point is to
    /// stop holding a *worker* too.
    async fn store_tokens(
        &self,
        parsed: TokenResponse,
        started: GrantStamp,
        new_session: bool,
    ) -> Result<TokenSet> {
        let this = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            this.store_tokens_blocking(parsed, started, new_session)
        })
        .await
        .context("token persistence task failed")?
    }

    /// Stores a grant that started at `started`. `new_session` marks an
    /// interactive sign-in, which starts a new session generation so that any
    /// refresh still in flight from before it can no longer store or delete
    /// anything.
    fn store_tokens_blocking(
        &self,
        parsed: TokenResponse,
        started: GrantStamp,
        new_session: bool,
    ) -> Result<TokenSet> {
        let _persist = self
            .persist_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let token_set = {
            let mut inner = self
                .inner
                .write()
                .map_err(|_| anyhow!("auth state poisoned"))?;
            let current = inner.grant_stamp();
            // Tenant drift, checked the way `store_last_result_if_current` checks it:
            // against the tenant the grant *started* under, not the one that happens
            // to be current now. These tokens were issued by `started`'s
            // authorization server; filing them under whatever is configured at this
            // instant is the one way this can be actively wrong rather than merely
            // stale.
            if current.tenant != started.tenant {
                drop(inner);
                warn!(
                    "the configured instance changed while signing in; discarding tokens issued by the previous one"
                );
                // The refresh token alone is kept, under the tenant that issued it:
                // the server may already have spent the one it replaces, so dropping
                // it left switching back with a dead sign-in. Only for a refresh in
                // an unbroken session — anything else would undo a sign-out.
                if !new_session
                    && current.session == started.session
                    && let Some(rt) = &parsed.refresh_token
                    && let Err(e) = save_refresh_entry(
                        self.refresh_index,
                        &started.tenant.entry(KEYRING_REFRESH_PREFIX),
                        rt,
                    )
                {
                    warn!(
                        error = %e,
                        "could not save the previous instance's renewed sign-in; switching back may require signing in again"
                    );
                }
                bail!("the instance changed while signing in; sign in again");
            }
            // The operator signed out (or signed in afresh) while this grant was in
            // flight. Storing it would silently undo that sign-out.
            if current.session != started.session {
                warn!("the session ended while a grant was in flight; discarding its tokens");
                bail!("you were signed out while this sign-in was in progress; sign in again");
            }
            // Prefer what the server said it granted; fall back to the token's own
            // claim when the response omits `scope`, and on a refresh to what this
            // session was already granted. RFC 6749 §5.1 lets a refresh response
            // omit `scope` when it is unchanged, so with an opaque token reading the
            // omission as "unknowable" flipped `management_grant()` to `None` and
            // blocked writes mid-session. An interactive sign-in never inherits: it
            // may be a different operator, and its grant is the one just consented.
            let previous_scope = (!new_session)
                .then(|| inner.tokens.as_ref().and_then(|t| t.granted_scope.clone()))
                .flatten();
            let granted_scope = parsed
                .scope
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| scope_claim_from_jwt(&parsed.access_token))
                .or(previous_scope);
            // RFC 6749 §6 lets the server omit `refresh_token` when it does not rotate
            // the grant, in which case the existing one stays valid. Taking the
            // response at face value dropped it, leaving the session dependent on the
            // keyring copy — and that copy is explicitly allowed not to exist, since a
            // keyring write failure is downgraded to a warning below. The two together
            // turned a non-rotating server plus a locked keychain into "not
            // authenticated" mid-session, which is exactly the forced re-login this
            // function exists to prevent.
            //
            // Only a refresh carries it over. An interactive sign-in is a new grant,
            // possibly by a different operator (`sign_in` runs it after a failed
            // restore that can leave the previous session's tokens in memory), and
            // pairing its access token with the previous refresh token would revive
            // that operator's session on the next refresh.
            let previous_refresh = (!new_session)
                .then(|| inner.tokens.as_ref().and_then(|t| t.refresh_token.clone()))
                .flatten();
            let now = Timestamp::now();
            let token_set = TokenSet {
                access_token: parsed.access_token.clone(),
                refresh_token: parsed.refresh_token.clone().or(previous_refresh),
                refresh_at: refresh_deadline(now, parsed.expires_in),
                expires_at: now + SignedDuration::from_secs(token_lifetime(parsed.expires_in)),
                granted_scope,
            };
            // In-memory first, persistence second — the order is load-bearing.
            //
            // The server has already rotated the grant by the time we get here: the
            // old refresh token is spent whether or not we manage to write the new
            // one. So a keyring failure must not propagate out of `refresh()` and
            // discard a token set that is perfectly valid. It used to: a locked
            // keychain or a Secret Service outage returned `Err`, the fresh access
            // *and* refresh tokens were dropped, and the next attempt replayed the
            // consumed refresh token into the `invalid_grant` arm above — which
            // deletes the credential. A transient OS fault became a forced
            // interactive sign-in.
            //
            // Degrading to "no persistence this session" is the honest failure: the
            // access token is in-memory only by design anyway, so the session
            // continues and only survival across a restart is lost.
            inner.tokens = Some(token_set.clone());
            if new_session {
                inner.session += 1;
            }
            token_set
        };
        // Outside `inner` (a keyring round trip must not stall every reader of the
        // auth state) but inside `persist_lock`, so a sign-out cannot slip between
        // the session check above and this write.
        let entry = started.tenant.entry(KEYRING_REFRESH_PREFIX);
        match parsed.refresh_token {
            Some(ref rt) => {
                // Indexed first, so `logout` finds it whichever tenant is current
                // then. A token that cannot be indexed is not written at all.
                if let Err(e) = save_refresh_entry(self.refresh_index, &entry, rt) {
                    warn!(
                        error = %e,
                        "could not persist the refresh token; this session stays signed in but a restart will require signing in again"
                    );
                    // The warning above is only true if nothing older is left behind.
                    // A new sign-in whose own token did not land used to keep the
                    // previous session's entry, so the next launch restored it and
                    // silently signed the earlier operator back in — on a shared
                    // workstation, the exact door the `None` arm below closes.
                    if new_session {
                        Self::delete_previous_refresh_entries(&entry);
                    }
                }
            }
            // A new sign-in that issued no refresh token must not leave the previous
            // session's on disk, or the next launch restores it. That includes the
            // pre-tenant-scoping entry, as `logout` does: a migration whose write
            // failed leaves it in place, and the next keyring read adopts it.
            None if new_session => Self::delete_previous_refresh_entries(&entry),
            None => {}
        }
        Ok(token_set)
    }

    /// Best-effort removal of the saved refresh tokens a new sign-in must not leave
    /// behind: the tenant's own entry and the pre-tenant-scoping one.
    fn delete_previous_refresh_entries(entry: &str) {
        for stale in [entry, LEGACY_KEYRING_USER_REFRESH] {
            if let Err(e) = delete_keyring(stale) {
                warn!(error = %e, "could not delete the previous session's refresh token");
            }
        }
    }

    fn clear_tokens_locked(&self) {
        if let Ok(mut inner) = self.inner.write() {
            inner.tokens = None;
        }
    }

    /// Marks the cached access token stale so the next `access_token()` call
    /// refreshes it. The API client calls this when a request returns 401 with an
    /// otherwise-unexpired token (revoked/invalidated server-side): staleness is
    /// purely time-based, so without this the same dead token would be resent on
    /// every retry until the budget is exhausted.
    /// `stale` identifies the token that actually got the 401. Only that token is
    /// invalidated: a query fans out many concurrent requests, so a 401 issued
    /// against the *old* token routinely lands after the single-flight refresh has
    /// already stored a new one. Stamping unconditionally marked that fresh token
    /// stale, and a burst of in-flight 401s turned into a chain of redundant
    /// grants — the refresh lock serializes them but cannot suppress them.
    pub fn invalidate_access_token(&self, stale: &str) {
        if let Ok(mut inner) = self.inner.write()
            && let Some(tokens) = inner.tokens.as_mut()
            && tokens.access_token == stale
        {
            tokens.refresh_at = Timestamp::now() - SignedDuration::from_secs(1);
            // Its stated expiry no longer means anything: `keep_current_token` must
            // not fall back on a token the server refuses.
            tokens.expires_at = tokens.refresh_at;
        }
    }

    /// Signs out: ends the session, drops the in-memory tokens and deletes every
    /// saved refresh token — every tenant's, not just the configured one's.
    ///
    /// **Blocking** (keyring I/O) — async callers use [`Self::logout_async`].
    ///
    /// A tenant switch deliberately leaves the previous tenant's saved sign-in on
    /// disk so that switching back finds it. Deleting only the configured tenant's
    /// therefore left the others behind a clean-looking sign-out, and the next
    /// operator to point Settings at one of them was silently signed in as the
    /// previous one — with their scope, and with every action attributed to them.
    /// The index ([`index_refresh_entry`]) is what lets this find them all.
    ///
    /// Bumping the session generation is what makes the sign-out stick: a refresh
    /// or interactive grant already in flight carries the old generation, so
    /// `store_tokens_blocking` refuses it instead of writing the tokens straight
    /// back. `persist_lock` orders this against a store that has already passed
    /// that check.
    ///
    /// A keyring delete that *fails* is reported, not swallowed. The in-memory clear
    /// still happens first so the session ends either way, but returning `Ok(())`
    /// unconditionally meant the UI could show a clean sign-out over a refresh token
    /// still on disk — which the next `access_token()` would happily use to sign the
    /// next operator straight back in as the previous one. On a shared workstation
    /// that is the whole threat this function exists to close, so the operator has to
    /// be told when it did not work.
    ///
    /// A *missing* entry is not a failure: `delete_keyring` reports it as `Ok`, so
    /// signing out twice, or signing out of an install that never persisted a token,
    /// stays quiet.
    pub fn logout(&self) -> Result<()> {
        let _persist = self
            .persist_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // In-memory first, so the session is over regardless of what the keyring
        // does. A poisoned lock still holds the real state, and signing out is the
        // one operation that must not give up on it.
        let tenant = {
            let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
            inner.session += 1;
            inner.tokens = None;
            inner.tenant()
        };
        // The configured tenant's by name as well as through the index: an entry
        // saved before the index existed is in it only once its tenant was visited.
        let current = delete_keyring(&tenant.entry(KEYRING_REFRESH_PREFIX));
        // Signing out of an install that still holds a pre-tenant-scoping entry must
        // clear that too, or the next `access_token()` migrates it straight back in.
        let legacy = delete_keyring(LEGACY_KEYRING_USER_REFRESH);
        let indexed = delete_indexed_refresh_entries(self.refresh_index);
        current.and(legacy).and(indexed).context(
            "signed out of this session, but a saved sign-in could not be deleted; \
             it may still be on this machine",
        )
    }

    /// [`Self::logout`] on a blocking thread, for the async command handlers.
    pub async fn logout_async(&self) -> Result<()> {
        let this = self.clone();
        tauri::async_runtime::spawn_blocking(move || this.logout())
            .await
            .context("sign-out task failed")?
    }
}

/// Proof that the caller holds the login gate; see [`AuthState::claim_login`].
struct LoginClaim<'a>(#[allow(dead_code)] tokio::sync::MutexGuard<'a, ()>);

impl AuthState {
    /// Interactive PKCE login: opens the browser and waits up to 3 minutes for the
    /// callback, then exchanges the code for tokens.
    pub async fn login_pkce(&self) -> Result<()> {
        let claim = self.claim_login()?;
        self.login_pkce_claimed(&claim, launch_browser).await
    }

    /// Signs out and runs the interactive flow, as one claim on the login gate.
    ///
    /// The gate is taken *before* the sign-out. `reauthorize` used to sign out and
    /// only then find the gate held, so a second click on Re-authorize bumped the
    /// session generation under the first click's pending consent — whose tokens
    /// `store_tokens` then discarded as "signed out while this sign-in was in
    /// progress" — and failed itself. `before_logout` runs once the claim is held,
    /// for the session state the caller clears.
    pub async fn reauthorize(&self, before_logout: impl Future<Output = ()>) -> Result<()> {
        let claim = self.claim_login()?;
        before_logout.await;
        self.logout_async().await?;
        self.login_pkce_claimed(&claim, launch_browser).await
    }

    fn claim_login(&self) -> Result<LoginClaim<'_>> {
        // One interactive flow at a time. Without this, a second sign-in (a
        // double-click on Sign in, or a retry while the first browser tab is still
        // open) raced to `bind` the same callback port and failed with "could not
        // bind … Is another instance of this app running?" — which sends the
        // operator hunting for a second copy of the app that does not exist, when
        // the port is held by this process's own in-flight flow. `try_lock` rather
        // than `lock`: queueing a second browser window behind a three-minute wait
        // is not what the operator asked for.
        //
        // The message does not suggest closing the tab: that releases nothing, the
        // flow waits out its three minutes for a callback either way.
        self.login_gate.try_lock().map(LoginClaim).map_err(|_| {
            anyhow!(
                "a sign-in is already in progress — finish it in the browser tab that opened, \
                 or wait up to three minutes for it to expire"
            )
        })
    }

    /// `launch` is [`launch_browser`] outside tests.
    async fn login_pkce_claimed(
        &self,
        _claim: &LoginClaim<'_>,
        launch: fn(&str) -> std::io::Result<()>,
    ) -> Result<()> {
        // One read, so the stamp, the client and its secret all describe the same
        // tenant. Sampled before the browser opens: an interactive flow waits up to
        // three minutes, ample room for the operator to change instance in Settings
        // (or sign out) while it is pending. See `GrantStamp`.
        let (client_id, client_secret, port, request_management, started) = {
            let inner = self
                .inner
                .read()
                .map_err(|_| anyhow!("auth state poisoned"))?;
            (
                inner.client_id.clone().ok_or_else(|| {
                    anyhow!(
                        "No Client ID is saved. Open Settings and enter the Client ID of your \
                         NinjaOne API app."
                    )
                })?,
                inner.client_secret.clone(),
                inner.callback_port,
                inner.request_management,
                inner.grant_stamp(),
            )
        };
        let base_url = started.tenant.base_url.clone();
        // Before the probe and the browser: both would send the operator — and the
        // code, verifier and client secret after them — wherever this points.
        if let Some(problem) = instance_url_problem(&base_url) {
            bail!("{problem}; correct the instance in Settings, then sign in again");
        }
        // Before the browser too: a secret the keyring could not produce at launch
        // is read again, and the exchange never goes out without it.
        let client_secret = match client_secret {
            ClientSecret::Known(secret) => secret,
            ClientSecret::Unreadable => self.reload_secret(&started).await?,
        };
        let scope = scope_for(request_management);

        let pkce = PkceChallenge::new();
        let state = random_url_token(32);
        // NinjaOne Native API clients register the loopback redirect as
        // `http://127.0.0.1` (host only) and accept any port per RFC 8252, so the
        // redirect_uri MUST use `127.0.0.1` (not `localhost`, which NinjaOne treats
        // as a different host) with no trailing path. The callback listener binds
        // 127.0.0.1 below, so the browser reaches it either way.
        let redirect_uri = format!("http://127.0.0.1:{port}");

        let auth_url = build_auth_url(
            &base_url,
            &client_id,
            &redirect_uri,
            &pkce.challenge,
            &state,
            scope,
        );

        // Pre-flight: NinjaOne's /ws/oauth/authorize returns 404 when it doesn't
        // recognize the client_id at this host (confirmed across every region). A
        // recognized client — even with no browser session — instead redirects to
        // the login page, so only a 404 is fatal. Catch it here with an actionable
        // message rather than opening the browser to a bare 404 and then waiting
        // out the 3-minute callback timeout. Best-effort: a probe error (offline,
        // proxy, …) falls through to the normal flow. The shared client never
        // follows a redirect (`state::build_http_client`), so the login page's
        // redirect is seen as itself rather than fetched.
        if let Ok(resp) = self
            .http
            .get(&auth_url)
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
            && resp.status() == reqwest::StatusCode::NOT_FOUND
        {
            bail!(
                "NinjaOne did not recognize this Client ID at {base_url} (HTTP 404). \
                 Check that Region/Instance matches the host you sign in to NinjaOne at, \
                 that the Client ID is copied correctly, and that the API app is a Native \
                 app with the Authorization Code grant and the Monitoring scope \
                 (plus Management, if you have enabled patch actions)."
            );
        }

        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .with_context(|| {
                // Not "another instance of this app": the default port, 11434, is
                // also Ollama's, and a second copy of this app is the less likely
                // holder. The port stays as it is — it is registered as the redirect
                // in customers' NinjaOne apps — so name the way out instead.
                format!(
                    "could not listen for the sign-in callback on 127.0.0.1:{port} — another \
                     program is using that port (Ollama, for one, uses 11434 by default), or \
                     another copy of this app is running. Close it, or change the callback \
                     port in Settings and add the matching redirect URI \
                     (http://127.0.0.1:<port>) to your NinjaOne API app."
                )
            })?;

        // Never the whole URL. The query string carries `state` — the anti-CSRF
        // nonce `handle_callback_conn` uses to decide which loopback request is the
        // genuine redirect — plus `code_challenge` and the client id. This crate logs
        // at debug by default in debug builds, so anything able to read the log
        // stream could end or spoof an in-progress sign-in on the callback port.
        // Everything diagnostic about this line survives dropping the query.
        debug!(url = %url_without_query(&auth_url), "opening browser for PKCE login");
        // Returning drops the listener, so the port is free for the next try.
        if !open_browser(auth_url, launch).await {
            bail!(
                "The browser could not be opened, so the sign-in was stopped. Set a default \
                 browser on this computer, then try again."
            );
        }

        let callback = timeout(
            std::time::Duration::from_secs(180),
            wait_for_callback(listener, &state),
        )
        .await
        .map_err(|_| {
            anyhow!(
                "Sign-in timed out: nothing came back from the browser within 3 minutes. \
                 Try again and finish the sign-in in the browser window."
            )
        })??;

        // Defense in depth. `wait_for_callback` only returns a redirect whose state
        // already matched, so this is unreachable — kept deliberately, in the same
        // spirit as the dry-run check being asserted at both the plan and the
        // dispatch site: a future change to the listener's filter must not silently
        // remove the state check from the flow.
        if callback.state != state {
            bail!(
                "The sign-in reply did not match this request, so it was ignored. \
                 Sign in again."
            );
        }
        if let Some(err) = callback.error {
            // The one authorization error with a specific, actionable fix: the app
            // registration doesn't carry a scope we asked for.
            if err.contains("invalid_scope") && request_management {
                bail!(
                    "NinjaOne rejected the requested scope ({scope}). Enable the \
                     Management scope on this API app in NinjaOne → Administration → \
                     Apps → API, then sign in again. To keep the app read-only instead, \
                     turn off Patch actions in Settings."
                );
            }
            bail!("NinjaOne refused the sign-in: {err}");
        }
        let code = callback.code.ok_or_else(|| {
            anyhow!("NinjaOne's sign-in reply carried no authorization code. Sign in again.")
        })?;

        let mut body = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", client_id),
            ("code_verifier", pkce.verifier),
        ];
        if let Some(secret) = client_secret {
            body.push(("client_secret", secret));
        }

        let resp = self
            .http
            .post(format!("{base_url}/ws/oauth/token"))
            .form(&body)
            .send()
            .await
            .context("token exchange request failed")?;

        if !resp.status().is_success() {
            let status = resp.status();
            if let Some(hint) = redirect_hint(&resp) {
                bail!("token exchange failed ({status}): {hint}");
            }
            let text = truncate_body(&resp.text().await.unwrap_or_default());
            bail!("token exchange failed ({status}): {text}");
        }

        let parsed: TokenResponse = resp.json().await.context("token exchange body")?;
        self.store_tokens(parsed, started, true).await?;
        Ok(())
    }
}

#[cfg(test)]
impl AuthState {
    /// Builds an already-authenticated client with a fixed access token, for tests
    /// that exercise the API client against a mock server without a real login.
    pub(crate) fn seeded(http: reqwest::Client, base_url: String, access_token: &str) -> Self {
        let inner = Inner {
            base_url,
            callback_port: 0,
            client_id: None,
            client_secret: ClientSecret::Known(None),
            tokens: Some(TokenSet {
                access_token: access_token.to_string(),
                refresh_token: None,
                refresh_at: Timestamp::now() + SignedDuration::from_secs(3600),
                expires_at: Timestamp::now() + SignedDuration::from_secs(3600),
                // Tests that drive the action endpoints need a write-capable grant.
                granted_scope: Some(SCOPE_WITH_ACTIONS.to_string()),
            }),
            request_management: false,
            session: 0,
        };
        Self {
            inner: Arc::new(RwLock::new(inner)),
            http,
            refresh_lock: Arc::new(tokio::sync::Mutex::new(None)),
            refresh_failures: Arc::new(AtomicU64::new(0)),
            login_gate: Arc::new(tokio::sync::Mutex::new(())),
            persist_lock: Arc::new(Mutex::new(())),
            refresh_index: refresh_index_entry(),
        }
    }

    /// Like `seeded`, but with a refresh token + client id so a 401 can drive a
    /// real `refresh()` round-trip against a mock token endpoint.
    pub(crate) fn seeded_refreshable(
        http: reqwest::Client,
        base_url: String,
        access_token: &str,
        refresh_token: &str,
        client_id: &str,
    ) -> Self {
        let inner = Inner {
            base_url,
            callback_port: 0,
            client_id: Some(client_id.to_string()),
            client_secret: ClientSecret::Known(None),
            tokens: Some(TokenSet {
                access_token: access_token.to_string(),
                refresh_token: Some(refresh_token.to_string()),
                refresh_at: Timestamp::now() + SignedDuration::from_secs(3600),
                expires_at: Timestamp::now() + SignedDuration::from_secs(3600),
                granted_scope: Some(SCOPE_WITH_ACTIONS.to_string()),
            }),
            request_management: false,
            session: 0,
        };
        Self {
            inner: Arc::new(RwLock::new(inner)),
            http,
            refresh_lock: Arc::new(tokio::sync::Mutex::new(None)),
            refresh_failures: Arc::new(AtomicU64::new(0)),
            login_gate: Arc::new(tokio::sync::Mutex::new(())),
            persist_lock: Arc::new(Mutex::new(())),
            refresh_index: refresh_index_entry(),
        }
    }
}

fn build_auth_url(
    base_url: &str,
    client_id: &str,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
    scope: &str,
) -> String {
    let q = [
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("scope", scope),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
    ]
    .iter()
    .map(|(k, v)| format!("{}={}", k, percent_encode(v)))
    .collect::<Vec<_>>()
    .join("&");
    format!("{base_url}/ws/oauth/authorize?{q}")
}

/// Percent-encodes a query value: every byte except the RFC 3986 unreserved set
/// (`A-Z a-z 0-9 - _ . ~`) becomes `%XX`, so a space is `%20`, never `+`.
fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    out
}

struct PkceChallenge {
    verifier: String,
    challenge: String,
}

impl PkceChallenge {
    fn new() -> Self {
        let verifier = random_url_token(64);
        let digest = Sha256::digest(verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(digest);
        Self {
            verifier,
            challenge,
        }
    }
}

fn random_url_token(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    crate::random::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

struct CallbackResult {
    code: Option<String>,
    state: String,
    error: Option<String>,
}

/// How long one connection gets to send its request line before it is abandoned.
/// A browser preconnect that opens a socket and sends nothing must not hold the
/// flow hostage for the caller's full three-minute budget.
const CALLBACK_SOCKET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Waits for the browser's redirect back to the loopback listener.
///
/// This **loops over connections** rather than taking the first one. The port is
/// an ordinary localhost port: browsers speculatively preconnect to it, favicon
/// requests arrive on it, extensions and local scanners probe it. Handling exactly
/// one accept meant any of those consumed the sign-in — either failing outright on
/// an empty read, or pinning the flow until the outer 180 s timeout fired, which is
/// the "a hung sign-in usually means the callback never arrived" symptom. A
/// connection that carries no `code`, `state` or `error` is answered with 404 and
/// the loop keeps waiting for the real redirect.
async fn wait_for_callback(listener: TcpListener, expected_state: &str) -> Result<CallbackResult> {
    loop {
        let (sock, _peer) = listener.accept().await.context("callback accept failed")?;
        // One deadline for the whole connection, not per read. The inner timeout is
        // rearmed on every successful read, so a client dribbling a byte every few
        // seconds could hold this serial listener open indefinitely and the real
        // redirect would queue behind it until the outer 3-minute budget expired.
        match timeout(
            CALLBACK_SOCKET_TIMEOUT,
            handle_callback_conn(sock, expected_state),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow!("callback connection exceeded its deadline")))
        {
            Ok(Some(result)) => return Ok(result),
            // Not the redirect — keep listening.
            Ok(None) => continue,
            // One bad connection (timeout, oversized body, truncated request) is not
            // a reason to fail the sign-in; the browser may still be about to arrive.
            Err(e) => {
                debug!(error = %e, "ignoring a non-callback connection on the loopback port");
                continue;
            }
        }
    }
}

/// Reads one connection and, if it is the OAuth redirect, answers the browser and
/// returns the parsed parameters. `Ok(None)` means "this was some other client" —
/// it is answered with a 404 and the caller keeps waiting.
async fn handle_callback_conn(
    mut sock: tokio::net::TcpStream,
    expected_state: &str,
) -> Result<Option<CallbackResult>> {
    let mut buf = [0u8; 4096];
    let mut total = Vec::new();
    loop {
        let n = timeout(CALLBACK_SOCKET_TIMEOUT, sock.read(&mut buf))
            .await
            .map_err(|_| anyhow!("callback connection idle for 10s"))?
            .context("callback read failed")?;
        if n == 0 {
            break;
        }
        total.extend_from_slice(&buf[..n]);
        if total.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if total.len() > 16 * 1024 {
            bail!("callback request exceeded 16 KB");
        }
    }

    let request = String::from_utf8_lossy(&total);
    let first_line = request
        .lines()
        .next()
        .ok_or_else(|| anyhow!("empty callback request"))?;
    let path = first_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow!("malformed callback request"))?;

    let query_start = path.find('?').map(|i| i + 1).unwrap_or(path.len());
    let query = &path[query_start..];

    let mut code = None;
    let mut state = None;
    let mut error = None;
    // Spec-conformant application/x-www-form-urlencoded parsing (RFC 6749 §4.1.2
    // redirect encoding): keys are percent-decoded too, and `+` means space.
    // Last-wins on duplicate keys.
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }

    // A redirect always carries `state`, and either `code` or `error` (RFC 6749
    // §4.1.2 / §4.1.2.1). Anything else is a preconnect, a favicon fetch or a
    // probe — send it away without ending the wait.
    //
    // Two conditions, both required, and both are what stop a third party ending
    // the sign-in:
    //
    // * `code` or `error` must be present. A request carrying only `state` used to
    //   satisfy the old "any one of the three" test and end the wait, after which
    //   `login_pkce` aborted the whole flow with "state mismatch — possible CSRF".
    //   Any local process could therefore kill an in-progress sign-in by fetching
    //   `http://127.0.0.1:<port>/?state=x`, and the operator saw a security error
    //   for what was really a stray request.
    // * `state` must equal the value this flow generated. RFC 6749 §4.1.2 requires
    //   the server to echo it, so the genuine redirect always carries it. Checking
    //   it *here* turns it from an abort into a filter: a request that does not
    //   know the state is answered with a 404 and the listener keeps waiting for
    //   the real one, instead of the flow failing closed on someone else's traffic.
    let is_redirect = (code.is_some() || error.is_some())
        && state.as_deref().is_some_and(|s| s == expected_state);
    if !is_redirect {
        if code.is_some() || error.is_some() {
            debug!("ignoring a callback-shaped request whose state did not match this flow");
        }
        let body = "<html><body><h1>Not found</h1></body></html>";
        let _ = sock
            .write_all(
                format!(
                    "HTTP/1.1 404 Not Found\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await;
        let _ = sock.shutdown().await;
        return Ok(None);
    }

    // `is_redirect` guarantees `code` or `error`, so these two arms are exhaustive.
    let (status, body) = if error.is_some() {
        (
            400,
            "<html><body><h1>Authentication failed</h1><p>You can close this tab and return to the app.</p></body></html>",
        )
    } else {
        (
            200,
            "<html><body style=\"background:#0f1117;color:#e2e4e9;font-family:sans-serif;text-align:center;padding:80px\"><h1>Login successful</h1><p>You can close this tab.</p></body></html>",
        )
    };

    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(response.as_bytes()).await;
    let _ = sock.shutdown().await;

    Ok(Some(CallbackResult {
        code,
        state: state.unwrap_or_default(),
        error,
    }))
}

/// The scheme, host and path of `url`, with the query string and fragment removed.
///
/// Used for logging URLs whose query carries secrets. Deliberately textual rather
/// than a `Url` parse: this must never fail or allocate its way into an error path,
/// and truncating at the first `?` or `#` is exactly the guarantee needed — anything
/// after either is dropped.
fn url_without_query(url: &str) -> &str {
    let end = url.find(['?', '#']).unwrap_or(url.len());
    &url[..end]
}

/// The real browser launch, which [`open_browser`] runs on a blocking thread.
fn launch_browser(url: &str) -> std::io::Result<()> {
    open::that_detached(url)
}

/// Whether a launch that returned an error may still have opened the browser.
///
/// `open` reports a launcher that ran and exited nonzero as `Other`; one that could
/// not be started keeps its OS kind. On Windows that status proves nothing:
/// `explorer.exe`, the fallback when PowerShell cannot start, can exit 1 after
/// handing the URL over. A real `Start-Process` failure looks the same, so both wait.
fn may_have_opened(kind: std::io::ErrorKind, windows: bool) -> bool {
    windows && kind == std::io::ErrorKind::Other
}

/// Opens the authorize URL in the default browser without holding a runtime worker.
///
/// `open::that` waits for its launcher to exit, and it ran on a tokio worker: on
/// Windows that is a whole `powershell.exe` start-up, and a generic-desktop
/// `xdg-open` runs a browser that was not already open in the foreground, pinning
/// the worker until the browser closed — before the callback's three-minute clock
/// had even started. `that_detached` watches each launcher only briefly (250 ms;
/// macOS's `/usr/bin/open` returns at once), and runs on a blocking thread here.
///
/// A failure is logged by kind only. `open` builds its error from the launcher's
/// whole command line — the authorize URL, `state` and `code_challenge` included —
/// so the `?err` this used to log put them in the log file of a release build.
///
/// Returns whether the browser may have opened ([`may_have_opened`]), and nothing of
/// why not, for the same reason. The caller stops on `false`: the URL is shown nowhere
/// the operator could open it from, so waiting for the callback could only time out.
async fn open_browser(auth_url: String, launch: fn(&str) -> std::io::Result<()>) -> bool {
    let logged = url_without_query(&auth_url).to_string();
    match tauri::async_runtime::spawn_blocking(move || launch(&auth_url)).await {
        Ok(Ok(())) => true,
        Ok(Err(err)) => {
            let keep_waiting = may_have_opened(err.kind(), cfg!(windows));
            warn!(
                kind = ?err.kind(),
                url = %logged,
                keep_waiting,
                "the browser launch reported a failure"
            );
            keep_waiting
        }
        // Not the join error's text: a panic payload is the launcher's to word.
        Err(_) => {
            warn!(url = %logged, "the browser launch task failed");
            false
        }
    }
}

// --- Keyring wrappers ---------------------------------------------------------

/// Entry name holding `prefix`'s credential for one tenant.
///
/// Both entries used to be bare constants shared by every tenant, so signing into a
/// second instance or client id overwrote the first one's credential, and
/// [`AuthState::access_token`]'s keyring fallback replayed whatever was stored
/// against whatever host happened to be configured. `last_result`, the job store and
/// the whole-fleet caches are all tenant-stamped; the credential was the one place
/// that was not.
///
/// The tenant is hashed rather than interpolated so the entry name stays a bounded
/// ASCII string — Windows Credential Manager and the Secret Service each have their
/// own limits on length and encoding — and so an instance URL never becomes a
/// keychain label. Truncating to 8 bytes is ample: this only has to distinguish the
/// handful of tenants one operator uses, and a collision would merely reuse an entry
/// the same way the old global name did.
fn tenant_entry(prefix: &str, base_url: &str, client_id: Option<&str>) -> String {
    use std::fmt::Write as _;

    let mut hasher = Sha256::new();
    hasher.update(base_url.trim_end_matches('/').as_bytes());
    hasher.update([0x1f]);
    hasher.update(client_id.unwrap_or_default().as_bytes());
    let digest = hasher.finalize();

    let mut name = String::with_capacity(prefix.len() + 17);
    name.push_str(prefix);
    name.push('.');
    for byte in &digest[..8] {
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// Reads this tenant's credential, adopting a pre-tenant-scoped one on first use.
///
/// An install that predates tenant scoping has a single global entry. Which tenant
/// wrote it is unknowable, but a one-tenant install is the overwhelming case, so it
/// is adopted by the tenant configured now and the global entry removed. A
/// multi-tenant install loses at most one stored sign-in, once — and only has to
/// sign in again, since nothing else depends on it.
///
/// `save` writes the adopted value under the tenant's name: [`save_keyring`] for a
/// client secret, [`save_refresh_entry`] for a refresh token, which must be indexed.
fn load_tenant_keyring(
    prefix: &str,
    legacy: &str,
    base_url: &str,
    client_id: Option<&str>,
    save: impl FnOnce(&str, &str) -> Result<()>,
) -> Result<Option<String>> {
    let name = tenant_entry(prefix, base_url, client_id);
    if let Some(value) = load_keyring(&name)? {
        return Ok(Some(value));
    }
    let Some(value) = load_keyring(legacy)? else {
        return Ok(None);
    };
    match save(&name, &value) {
        // Only drop the global entry once the scoped one is safely written.
        Ok(()) => {
            let _ = delete_keyring(legacy);
        }
        Err(e) => {
            warn!(error = %e, "could not migrate the stored credential to a tenant-scoped entry")
        }
    }
    Ok(Some(value))
}

/// This tenant's client secret — [`load_tenant_keyring`] for the secret entries.
fn load_tenant_secret(base_url: &str, client_id: Option<&str>) -> Result<Option<String>> {
    load_tenant_keyring(
        KEYRING_SECRET_PREFIX,
        LEGACY_KEYRING_USER_SECRET,
        base_url,
        client_id,
        save_keyring,
    )
}

// --- The saved-sign-in index --------------------------------------------------
//
// A tenant switch keeps the previous tenant's refresh token so that switching back
// finds it, so the keyring can hold one per instance/client id the operator has
// used — and a keyring cannot be listed portably. The index names them so that
// `logout` can delete them all. It is itself a keyring entry rather than a file:
// it lives and dies with the tokens it names (same machine, same profile, same
// "reset the keychain"), where a file in the config directory could be deleted,
// roam, or be restored from a backup independently of them.

/// Whether `name` is a tenant refresh-token entry as [`tenant_entry`] spells it.
/// Every name read back from the index is held to this, so whatever the index holds
/// can make `logout` delete only refresh tokens — never a client secret, never the
/// index itself.
fn is_refresh_entry_name(name: &str) -> bool {
    name.strip_prefix(KEYRING_REFRESH_PREFIX)
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(|hash| {
            hash.len() == 16 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// The entry names in the index stored at `index`, one per line. A line that is not
/// a refresh-token entry name is dropped rather than failing the read.
fn read_refresh_index(index: &str) -> Result<Vec<String>> {
    Ok(load_keyring(index)?
        .map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|name| is_refresh_entry_name(name))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default())
}

/// Adds `entry` to the index at `index`, if it is not there already. Callers hold
/// `persist_lock`, which serializes this read-modify-write.
fn index_refresh_entry(index: &str, entry: &str) -> Result<()> {
    let mut names = read_refresh_index(index)?;
    if names.iter().any(|name| name == entry) {
        return Ok(());
    }
    names.push(entry.to_string());
    save_keyring(index, &names.join("\n"))
}

/// Writes a tenant's refresh token, indexing its entry first: an indexed entry with
/// nothing behind it costs `logout` one no-op delete, while a token the index does
/// not name is exactly the one a sign-out could not find. So a token whose entry
/// cannot be indexed is not written at all — the same "no persistence this session"
/// a failed token write already degrades to.
fn save_refresh_entry(index: &str, entry: &str, token: &str) -> Result<()> {
    index_refresh_entry(index, entry).context("record the saved sign-in for sign-out")?;
    save_keyring(entry, token)
}

/// Deletes every entry the index at `index` names, then the index itself — but only
/// when every delete succeeded, so a sign-out that could not finish leaves the names
/// for the next one to retry. The first failure is returned.
fn delete_indexed_refresh_entries(index: &str) -> Result<()> {
    let mut first_failure = None;
    for name in read_refresh_index(index)? {
        if let Err(e) = delete_keyring(&name) {
            first_failure.get_or_insert(e);
        }
    }
    match first_failure {
        Some(e) => Err(e),
        None => delete_keyring(index),
    }
}

/// Opens `user`'s entry under this app's service.
///
/// On Windows it asks for `Local` persistence. The Credential Manager store
/// defaults to `Enterprise`, which roams with the user's profile: the refresh token
/// — a fleet-wide `management` grant once actions are on — and the client secret
/// were copied to the profile server and to every machine the operator logs on to.
/// Persistence applies when a secret is written, so an entry saved before this
/// moves to `Local` at its next write (a rotation or a sign-in).
///
/// `cfg!`, not `#[cfg]`, so the Windows arm type-checks on every platform; the
/// other stores take no modifiers, and an empty map is the same as none.
#[cfg(not(test))]
fn keyring_entry(user: &str) -> keyring::Result<keyring_core::Entry> {
    // `keyring` installs the platform store as keyring-core's default on first
    // use; `keyring_core::Entry` has no default store until it has.
    if keyring::Entry::store_status().is_err() {
        return Err(keyring::Error::NoDefaultStore);
    }
    let mut modifiers = std::collections::HashMap::new();
    if cfg!(windows) {
        modifiers.insert("persistence", "Local");
    }
    keyring_core::Entry::new_with_modifiers(KEYRING_SERVICE, user, &modifiers)
}

#[cfg(not(test))]
fn save_keyring(user: &str, value: &str) -> Result<()> {
    keyring_entry(user)
        .context("open keyring entry")?
        .set_password(value)
        .context("keyring write")
}

/// `Ok(None)` means "no such entry" — a signed-out install, not a fault. `Err` is a
/// real keyring failure (locked keychain, no Secret Service), which callers must be
/// able to tell apart: reporting both as "not authenticated" sent the operator to
/// re-run a sign-in that could not have helped.
#[cfg(not(test))]
fn load_keyring(user: &str) -> Result<Option<String>> {
    let entry = keyring_entry(user).context("open keyring entry")?;
    match entry.get_password() {
        Ok(v) => Ok(Some(v)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e).context("keyring read"),
    }
}

#[cfg(not(test))]
fn delete_keyring(user: &str) -> Result<()> {
    let entry = keyring_entry(user).context("open keyring entry")?;
    match entry.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e).context("keyring delete"),
    }
}

/// In-process stand-in for the OS keyring, used by unit tests only.
///
/// A unit test must never touch the operator's real keychain. `AuthState::new` reads
/// the client secret on construction, so *every* test that builds one used to reach
/// the live keyring: on a desktop with a GUI that raises an OS permission dialog and
/// the entire `just test` run blocks on it indefinitely. CI never caught it because
/// headless runners return an error instead of prompting — the failure mode was
/// exclusive to developer machines. As a bonus this makes the round-trip assertions
/// mean something, where against the real keyring they could only be written as
/// "may or may not have been accepted".
#[cfg(test)]
mod test_keyring {
    use std::collections::{HashMap, HashSet};
    use std::sync::{Mutex, OnceLock};

    pub(super) fn store() -> &'static Mutex<HashMap<String, String>> {
        static STORE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
        STORE.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Entries whose writes fail, standing in for a locked keychain. Per entry
    /// rather than a global switch: tests share this keyring and run in parallel,
    /// so a fault must only reach the tenant that asked for it.
    pub(super) fn refusing() -> &'static Mutex<HashSet<String>> {
        static REFUSING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        REFUSING.get_or_init(|| Mutex::new(HashSet::new()))
    }

    pub(super) fn refuse_writes_to(user: &str) {
        refusing().lock().unwrap().insert(user.to_string());
    }

    /// Entries whose deletes fail. Apart from [`refusing`], because a test of the
    /// write path needs the delete that follows a refused write to land.
    pub(super) fn undeletable() -> &'static Mutex<HashSet<String>> {
        static UNDELETABLE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        UNDELETABLE.get_or_init(|| Mutex::new(HashSet::new()))
    }

    pub(super) fn refuse_deletes_of(user: &str) {
        undeletable().lock().unwrap().insert(user.to_string());
    }

    /// How many times each entry has been read, so a test can prove a read was
    /// shared rather than repeated.
    pub(super) fn reads() -> &'static Mutex<HashMap<String, usize>> {
        static READS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
        READS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(super) fn reads_of(user: &str) -> usize {
        reads().lock().unwrap().get(user).copied().unwrap_or(0)
    }

    /// Entries whose reads stall, standing in for a slow keychain. A sharing test
    /// needs the first read still in flight while the other callers queue behind
    /// it; a HashMap read otherwise finishes before `join!` has polled them.
    pub(super) fn slow() -> &'static Mutex<HashMap<String, std::time::Duration>> {
        static SLOW: OnceLock<Mutex<HashMap<String, std::time::Duration>>> = OnceLock::new();
        SLOW.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(super) fn slow_reads_of(user: &str, delay: std::time::Duration) {
        slow().lock().unwrap().insert(user.to_string(), delay);
    }

    /// Entries whose reads fail, standing in for a locked keychain on the read side.
    pub(super) fn unreadable() -> &'static Mutex<HashSet<String>> {
        static UNREADABLE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        UNREADABLE.get_or_init(|| Mutex::new(HashSet::new()))
    }

    pub(super) fn refuse_reads_of(user: &str) {
        unreadable().lock().unwrap().insert(user.to_string());
    }

    /// The keychain unlocked: `user` reads again.
    pub(super) fn allow_reads_of(user: &str) {
        unreadable().lock().unwrap().remove(user);
    }
}

#[cfg(test)]
fn save_keyring(user: &str, value: &str) -> Result<()> {
    if test_keyring::refusing()
        .lock()
        .map_err(|_| anyhow!("test keyring poisoned"))?
        .contains(user)
    {
        bail!("test keyring refuses to store {user}");
    }
    test_keyring::store()
        .lock()
        .map_err(|_| anyhow!("test keyring poisoned"))?
        .insert(user.to_string(), value.to_string());
    Ok(())
}

#[cfg(test)]
fn load_keyring(user: &str) -> Result<Option<String>> {
    *test_keyring::reads()
        .lock()
        .map_err(|_| anyhow!("test keyring poisoned"))?
        .entry(user.to_string())
        .or_default() += 1;
    // On the blocking thread the real keyring call would occupy, so a sleep is
    // what a slow Secret Service looks like to the runtime.
    let stall = test_keyring::slow()
        .lock()
        .map_err(|_| anyhow!("test keyring poisoned"))?
        .get(user)
        .copied();
    if let Some(delay) = stall {
        std::thread::sleep(delay);
    }
    if test_keyring::unreadable()
        .lock()
        .map_err(|_| anyhow!("test keyring poisoned"))?
        .contains(user)
    {
        bail!("test keyring refuses to read {user}");
    }
    Ok(test_keyring::store()
        .lock()
        .map_err(|_| anyhow!("test keyring poisoned"))?
        .get(user)
        .cloned())
}

#[cfg(test)]
fn delete_keyring(user: &str) -> Result<()> {
    if test_keyring::undeletable()
        .lock()
        .map_err(|_| anyhow!("test keyring poisoned"))?
        .contains(user)
    {
        bail!("test keyring refuses to delete {user}");
    }
    test_keyring::store()
        .lock()
        .map_err(|_| anyhow!("test keyring poisoned"))?
        .remove(user);
    Ok(())
}

#[cfg(test)]
mod tests;
