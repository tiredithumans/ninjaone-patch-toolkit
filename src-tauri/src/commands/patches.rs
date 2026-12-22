use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::Context as _;
use jiff::Timestamp;
use serde::Deserialize;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use crate::api::patches::SlicePlan;
use crate::api::{NinjaApiClient, ProgressFn};
use crate::changes::{self, RunSnapshot};
use crate::error::{ERR_CANCELLED, UiError};
use crate::exploits::ExploitSnapshot;
use crate::filter::FilterParams;
use crate::first_seen::{self, Family, FeedObservation, Observation, Resolver, TenantLedger};
use crate::model::{Device, DeviceGroup, Patch, PatchRow, PatchStatus, PatchType};
use crate::rows::{
    ComplianceBucket, DeviceDetail, DeviceSummary, FirstSeenTracking, GroupBy, GroupPage,
    InstallWindow, LookupMaps, OS_TYPE_LABEL, PatchFamilies, PatchRecord, PatchSource, QueryResult,
    QuerySummary, RebootSort, RowSort, SOFTWARE_TYPE_LABEL, SelectionProbe, SelectionStatus,
    SlaCutoffs, build_age_buckets, build_approval_backlog, build_compliance,
    build_compliance_by_os, build_device_backlogs, build_device_summaries, build_failures,
    build_groups, build_query_scope, build_rows, build_severity_by_org, build_time_to_install,
    group_member_page, page_rows, reboot_page, slice_groups, sort_device_summaries, sort_order,
    uncounted_orgs,
};
use crate::settings::{MAX_WINDOW_DAYS, SlaPolicy};
use crate::state::{AppState, CurrentPatches, LookupSet, Memo, PersistGate, StoreOutcome};

/// The org/location/role lookups a query joins against, shared behind the cache's
/// `Arc` so a cache hit hands out a cheap refcount bump instead of a deep clone.
type Lookups = Arc<LookupSet>;

/// Size of the first page of detail rows returned inline by `query_patches`. Must
/// match the frontend's `PATCHES_PAGE_SIZE` so the seeded page fills the table's
/// first page exactly (later pages come from `get_patch_rows`).
const FIRST_PAGE_ROWS: usize = 100;

/// Hard cap on how many rows one paging call may return.
///
/// The write path re-checks every guardrail backend-side precisely because a stale
/// or modified frontend must not be able to widen what it asks for; the read path
/// took `offset`/`limit` verbatim, so the one cap that existed (`GROUP_MEMBER_LIMIT`)
/// lived frontend-side and a `limit` of `usize::MAX` cloned the entire cache into a
/// single IPC response — the exact whole-fleet serialization the paging design
/// exists to avoid.
const MAX_PAGE_LIMIT: usize = 1_000;

/// Most device groups one query may scope to. Every selected group costs a member
/// read on every query, the auto-refresh ticks included, and the selection arrives
/// from the frontend (a view link, a preset) unchecked. Fifty is far past any
/// hand-picked selection yet bounds the fan-out a stale or crafted one can cause. A
/// larger selection is refused, never truncated: dropping groups would silently
/// narrow the scope, and a narrower scope reads as a healthier fleet.
const MAX_GROUPS_PER_QUERY: usize = 50;

/// Refuses a device-group selection past [`MAX_GROUPS_PER_QUERY`]. Shared by the
/// pre-check in [`query_patches`] and its backstop in [`QueryPlan::build`].
fn check_group_cap(ids: &[i64]) -> Result<(), String> {
    if ids.len() > MAX_GROUPS_PER_QUERY {
        return Err(format!(
            "a query can scope to at most {MAX_GROUPS_PER_QUERY} device groups; {} are \
             selected — narrow the selection",
            ids.len()
        ));
    }
    Ok(())
}

/// Member reads in flight at once. Enough that a several-group scope costs about
/// one round trip; few enough not to burst the tenant's rate limit alongside the
/// whole-fleet legs running in the same `join!`.
const GROUP_READ_CONCURRENCY: usize = 4;

/// Clamps a requested page window to something the backend is willing to serve.
fn clamp_page(limit: usize) -> usize {
    limit.min(MAX_PAGE_LIMIT)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchQueryArgs {
    pub filter: FilterParams,
    pub patch_type: PatchType,
    pub statuses: Vec<PatchStatus>,
    /// Overrides the configured install-history lookback window (days). Ignored
    /// when `filter` carries an absolute install range, which replaces it.
    #[serde(default)]
    pub install_after_days: Option<i64>,
}

/// Incremental progress for an in-flight `query_patches`, emitted on the
/// `query:progress` event so the UI can show live record counts. `query_id`
/// echoes the value the frontend passed so it can drop events from a superseded
/// run. Crate-visible so the IPC fixture (`fixtures::ipc_fixture_is_current`) can
/// emit one — the frontend's listener decodes it and nothing else tests that shape.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QueryProgressEvent {
    pub(crate) query_id: u64,
    pub(crate) stage: &'static str,
    pub(crate) loaded: usize,
    /// How many records this stage's feed holds, when NinjaOne announced it (a
    /// cursor's `count`); absent for the device inventory, which announces nothing,
    /// and for the rollup stage. What lets the UI draw a bar instead of a counter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) total: Option<usize>,
}

/// Best-effort emit of a progress event (a dropped event just means one fewer UI
/// update, never a failed query).
fn emit_progress(
    app: &AppHandle,
    query_id: u64,
    stage: &'static str,
    loaded: usize,
    total: Option<usize>,
) {
    let _ = app.emit(
        "query:progress",
        QueryProgressEvent {
            query_id,
            stage,
            loaded,
            total,
        },
    );
}

/// Fetches devices and patches for the chosen filter/type/status, joins them into
/// per-server detail rows, and computes the reboot/compliance rollups. The result
/// is cached for the Excel exporter.
#[tauri::command]
pub async fn query_patches(
    state: State<'_, AppState>,
    app: AppHandle,
    args: PatchQueryArgs,
    query_id: Option<u64>,
    force_refresh: Option<bool>,
) -> Result<QuerySummary, UiError> {
    // Re-checked backend-side even though the UI cannot produce it: an empty status
    // list can only ever return an empty table, and reaching the fetch anyway starts
    // the most expensive thing this app does — a whole-fleet inventory sweep plus, on
    // a cold cache, a six-figure third-party patch feed. A stale or hand-built
    // frontend payload must not be able to ask for that.
    if args.statuses.is_empty() {
        return Err(UiError::new(
            "Select at least one patch status before running a query.",
        ));
    }
    // Validated before the token is claimed: a malformed range must not supersede a
    // good query that is still in flight. `QueryPlan::build` re-checks it — and, like
    // it, only when the range can matter at all.
    if args.statuses.iter().any(|s| s.is_install_history()) {
        args.filter
            .install_range(Timestamp::now().as_second())
            .map_err(UiError::new)?;
    }
    // Before the token too, for the same reason: a refused selection must not
    // supersede a good query in flight. `QueryPlan::build` re-checks it.
    check_group_cap(&args.filter.device_group_ids).map_err(UiError::new)?;
    let settings = state.settings_snapshot();
    // Claimed before any fetch so overlapping queries are ordered by *start*, and so
    // the result is stamped with the tenant it was actually fetched under. Redeemed
    // at the store below.
    let token = state.begin_query();
    // The operator's way out of a fetch that can run for minutes. Raced against the
    // two awaits below that do the work; when it wins they are dropped, and the
    // requests in flight with them.
    let cancelled = state.query_cancelled(&token);
    tokio::pin!(cancelled);
    // The tenant the rows are fetched under — the key for the run snapshot and the
    // first-seen ledger alike.
    let tenant = token.tenant_label();
    // `qid` (0 when the frontend omits it) lets the frontend drop progress events
    // tagged with a run it has already superseded. Display only — the authoritative
    // ordering is `token`, which the frontend cannot influence.
    let qid = query_id.unwrap_or(0);
    // A re-filter (Run query) reuses the cached whole-fleet data; an auto-refresh
    // tick / manual refresh passes `force_refresh` to pull fresh patch state.
    let force = force_refresh.unwrap_or(false);
    let progress = move |stage: &'static str, loaded: usize, total: Option<usize>| {
        emit_progress(&app, qid, stage, loaded, total)
    };

    // Whole-fleet devices + current patches come from `AppState`'s caches, so a scope
    // change re-filters them client-side with no refetch. Both are taken as futures
    // (each carrying its own progress reporter) so a *cold* fetch still resolves
    // concurrently with the lookups and install-history fetches inside `run_query`;
    // a cache hit resolves instantly. `force` bypasses the current-patch TTL.
    let p_devices = |n: usize, total: Option<usize>| progress("devices", n, total);
    let p_os = |n: usize, total: Option<usize>| progress("osPatches", n, total);
    let p_sw = |n: usize, total: Option<usize>| progress("swPatches", n, total);
    let devices_fut = state.fleet_devices_with_time(Some(&p_devices as &ProgressFn));
    // The requested `PatchType` decides which families are fetched at all — a
    // family this query can't display is never worth a whole-fleet page-through.
    // A query scoped by organization, location or role asks only for that scope
    // when no fresh whole-fleet copy is cached; the rows are scoped client-side
    // either way.
    let identity_scope = args.filter.identity_scope();
    let current_fut = state.fleet_current_patches(
        force,
        args.patch_type.includes_os(),
        args.patch_type.includes_software(),
        identity_scope.as_ref(),
        Some(&p_os as &ProgressFn),
        Some(&p_sw as &ProgressFn),
    );

    // This tenant's record of when each pending patch was first seen. Loaded on a
    // blocking thread (the first query of a session reads a file) concurrently with
    // the fetch; later queries take the copy this process holds.
    let ledger_tenant = tenant.clone();
    // Public exploit data: whatever copy is loaded now, and a background refresh if
    // one is due. Never awaited — a query does not wait for a download.
    state.exploits.ensure_fresh(settings.exploit_data);
    let exploits = state.exploits.snapshot(settings.exploit_data);

    // Behind whatever the previous query is still writing: its observations are
    // this query's base.
    let persist = state.persist.clone();
    let ledger_fut = async move {
        persist.settled().await;
        tauri::async_runtime::spawn_blocking(move || first_seen::base(&ledger_tenant))
            .await
            .context("loading the first-seen ledger failed")
    };

    // What the changes diff needs from the request; `args` moves into the query.
    let statuses = args.statuses.clone();
    let install_days = args
        .statuses
        .iter()
        .any(|s| s.is_install_history())
        .then(|| {
            args.install_after_days
                .unwrap_or(settings.install_window_days)
                .clamp(1, MAX_WINDOW_DAYS)
        });

    let QueryRun {
        result,
        observation,
    } = unless_cancelled(
        &mut cancelled,
        qid,
        run_query(
            &state.api,
            state.lookups(),
            devices_fut,
            current_fut,
            ledger_fut,
            exploits,
            settings.install_window_days,
            // Clamped (inside `sla_policy`) for the same panic-guard reason as the
            // install window: every SLA window reaches `Duration::days` in the rollups,
            // and a settings.json predating the range validation can hold anything.
            // Read per query, so an SLA change in Settings reaches the next Run query
            // — a re-filter over the warm cache — with no refetch.
            settings.sla_policy(),
            settings.instance_base_url.clone(),
            args,
            Timestamp::now(),
            // Whatever is cached now, never a wait: the install-history legs start with
            // the others, and a cold start has nothing to cut them by. Scoped like the
            // `df` they send, which is this same scope's (`patch_filter`).
            state.slice_plan_in_hand(identity_scope.as_ref()),
            &progress,
        ),
    )
    .await?
    // Logged as well as shown: the log is what gets pasted when the app runs on
    // someone else's machine, and a fetch that failed used to leave no line at all.
    .map_err(|err| {
        let err = UiError::from(err);
        tracing::warn!(qid, error = err.message.as_str(), "query failed");
        err
    })?;

    // Timed with the fetch and the assembly (logged in `run_query`): on a six-figure
    // feed the fetch takes tens of seconds, and without these three numbers side by
    // side there was no telling whether a slow query was NinjaOne or this process.
    let diff_started = std::time::Instant::now();
    // The previous run's snapshot is this run's baseline; it may still be on its
    // way to disk (see `PersistGate`).
    state.persist.settled().await;
    let (result, snapshot) = unless_cancelled(
        &mut cancelled,
        qid,
        diff_against_previous_run(result, tenant.clone(), statuses, install_days),
    )
    .await??;
    let diff_ms = diff_started.elapsed().as_millis();

    // Hand the frontend a lightweight summary (first page + rollups) and keep the
    // full result in the tenant-stamped cache for paging (`get_patch_rows`) and
    // export — moving it in rather than cloning every row.
    let summary = QuerySummary::from_result(&result, FIRST_PAGE_ROWS);

    // One rollup line per completed query, so the app has a time dimension at all.
    // Written before the store: this records what this query *measured*, which is
    // true whether or not the result went on to win the cache — a superseded run
    // still observed the fleet. Off the runtime, per the concurrency rule.
    let entry =
        crate::history::RunRecord::from_result(&result, &settings.instance_base_url, &tenant);
    tokio::task::spawn_blocking(move || crate::history::record(&entry));

    let outcome = state.store_last_result_if_current(token, result);
    persist_if_stored(
        &state.persist,
        &outcome,
        vec![
            Box::new(move || changes::save(snapshot)),
            Box::new(move || first_seen::commit(&tenant, observation)),
        ],
    )
    .await;
    tracing::info!(qid, diff_ms, "query stored");
    summary_for(outcome, summary, qid)
}

/// A device's page in the NinjaOne console, for the drill-down's "Open in NinjaOne".
///
/// Built from the configured instance — an origin, which a stored value that is not
/// one never gets contacted as, here included (`settings::instance_url_problem`) —
/// and the device id alone, so nothing the frontend sends becomes part of an address
/// beyond a number. `0` is the orphan row's stand-in for "no device".
fn device_console_url(instance: &str, device_id: i64) -> Result<String, String> {
    if device_id <= 0 {
        return Err("That row has no device to open.".into());
    }
    if let Some(problem) = crate::settings::instance_url_problem(instance) {
        return Err(format!("{problem}; correct the instance in Settings"));
    }
    Ok(format!(
        "{}/#/deviceDashboard/{device_id}/overview",
        instance.trim_end_matches('/')
    ))
}

/// Opens a device's NinjaOne console page in the default browser. Read-only: it
/// navigates, and whatever the operator then does there is under their NinjaOne
/// sign-in, not this app's grant. On a blocking thread, like the sign-in's browser
/// launch (`open::that_detached` still watches its launcher briefly).
#[tauri::command]
pub async fn open_device_in_ninjaone(
    state: State<'_, AppState>,
    device_id: i64,
) -> Result<(), UiError> {
    let url = device_console_url(&state.settings_snapshot().instance_base_url, device_id)
        .map_err(UiError::new)?;
    open_in_browser(url).await
}

/// How to register the API client in NinjaOne: the README's section, on this fixed
/// address and no other.
const SETUP_GUIDE_URL: &str =
    "https://github.com/tiredithumans/ninjaone-patch-toolkit#ninjaone-setup";

/// Opens the setup guide in the default browser, for an operator whose first screen
/// asks for a client ID they do not have yet.
#[tauri::command]
pub async fn open_setup_guide() -> Result<(), UiError> {
    open_in_browser(SETUP_GUIDE_URL.to_string()).await
}

async fn open_in_browser(url: String) -> Result<(), UiError> {
    tokio::task::spawn_blocking(move || open::that_detached(&url))
        .await
        .map_err(|e| UiError::new(format!("opening the browser panicked: {e}")))?
        // By kind: `open` words its error with the launcher's whole command line.
        .map_err(|e| UiError::new(format!("Couldn't open the browser ({:?}).", e.kind())))
}

/// `work`, unless the operator cancels the query first — then `work` is dropped where
/// it stands and the query ends with [`ERR_CANCELLED`].
///
/// Dropping is the cancel. A fetch in flight is a future holding its requests, so
/// dropping it aborts them; a whole-fleet leg that had already finished stays
/// cached, and one cut short stores nothing — its cache slot's single-flight gate
/// is released for the next caller, which fetches. Nothing is stored, recorded in
/// the run history or persisted for a cancelled query: it never reached the token.
async fn unless_cancelled<T>(
    cancelled: &mut (impl Future<Output = ()> + Unpin),
    qid: u64,
    work: impl Future<Output = T>,
) -> Result<T, UiError> {
    tokio::select! {
        biased;
        () = cancelled => {
            tracing::info!(qid, "query cancelled");
            Err(UiError::coded(ERR_CANCELLED, "The query was cancelled."))
        }
        done = work => Ok(done),
    }
}

/// Stops every query in flight (`AppState::cancel_queries`). The query's own
/// `query_patches` call then fails with `ERR_CANCELLED`, which is how the frontend
/// learns it took effect; this only asks.
#[tauri::command]
pub fn cancel_query(state: State<'_, AppState>) -> Result<(), UiError> {
    state.cancel_queries();
    Ok(())
}

/// Persists what the next run reads — this run's snapshot as its changes baseline,
/// and its observations into the first-seen ledger — without holding the rows back
/// for it: the writes take their place in the [`PersistGate`] here and land after
/// the query has returned, and the next query waits for them before it reads either.
///
/// Only a stored result is persisted. A superseded one is by definition older than
/// the run that won the cache; writing it would roll the baseline backwards, and the
/// next diff would report changes that already happened. A dropped (tenant-drifted,
/// session-cleared) one belongs to nobody. A failed save is logged inside
/// `save`/`commit`; it never fails the query.
async fn persist_if_stored(
    gate: &PersistGate,
    outcome: &StoreOutcome,
    writes: Vec<Box<dyn FnOnce() + Send>>,
) {
    if matches!(outcome, StoreOutcome::Stored) {
        gate.queue(writes).await;
    }
}

/// Fills `result.changes` from the previous comparable run's snapshot and returns
/// this run's snapshot for the caller to persist once the result is stored.
///
/// Off the runtime: it walks every row, and reads a file unless the baseline is
/// the snapshot this process wrote last (`changes::load`). The run is compared
/// against whatever baseline is current *now*, so an auto-refresh tick diffs
/// against the run immediately before it in the same scope.
async fn diff_against_previous_run(
    mut result: QueryResult,
    tenant: String,
    statuses: Vec<PatchStatus>,
    install_days: Option<i64>,
) -> Result<(QueryResult, RunSnapshot), UiError> {
    tokio::task::spawn_blocking(move || {
        let scope = changes::scope_key(
            &result.scope.fingerprint,
            result.patch_families,
            install_days,
        );
        let previous = changes::load(&tenant, &scope);
        let snapshot = RunSnapshot::build(
            &result.rows,
            &tenant,
            scope,
            &result.generated_at,
            &statuses,
        );
        result.changes = changes::diff(previous.as_deref(), &snapshot);
        (result, snapshot)
    })
    .await
    .map_err(|e| UiError::new(format!("comparing with the previous run panicked: {e}")))
}

/// Decides what a query hands back once its cache write has been adjudicated.
///
/// Free and pure so the branch can be tested — the `query_patches` wrapper around
/// it needs a Tauri `State`/`AppHandle` and so had no test at all, which is
/// precisely where the tenant-drift bug lived.
///
/// The rule: return the summary only when the rows behind it are readable. Every
/// other path that shows those rows (`get_patch_rows`, the group pages, the Excel
/// export, the HTML report) reads the cache, so returning a summary whose write was
/// dropped puts rows on screen that none of them can reach.
fn summary_for(
    outcome: StoreOutcome,
    summary: QuerySummary,
    qid: u64,
) -> Result<QuerySummary, UiError> {
    match outcome {
        StoreOutcome::Stored => Ok(summary),
        // The frontend already drops this itself — it applies only its own newest
        // `query_seq` — so surfacing an error would blame the operator for a race
        // they neither caused nor can see.
        StoreOutcome::Superseded => {
            tracing::debug!(qid, "query superseded before its result could be cached");
            Ok(summary)
        }
        // The frontend guard is not enough here: `clear_session` bumps `query_seq`
        // only once the settings save replies, and this reply can land first, so
        // returning the summary painted the previous tenant's rows and rollups over
        // the new tenant's empty cache. Fail instead — the operator did just change
        // instance, so the message explains itself and re-running is the obvious
        // next step.
        StoreOutcome::TenantChanged => {
            tracing::info!(qid, "instance changed mid-query; discarding the result");
            Err(UiError::new(
                "The instance changed while this query was running, so its results were discarded. Run the query again.",
            ))
        }
        // Same shape as tenant drift, and for a sharper reason: the operator signed
        // out (or re-authorized as someone else) while this query was running, so
        // these rows belong to the session that just ended. Returning the summary
        // would paint them over a cache that deliberately refused to keep them.
        StoreOutcome::SessionCleared => {
            tracing::info!(qid, "session cleared mid-query; discarding the result");
            Err(UiError::new(
                "The session ended while this query was running, so its results were discarded. Sign in and run the query again.",
            ))
        }
        // Same shape again: the rows would be on screen while paging and
        // export fail. `with_current_result` reports the poisoning to those callers;
        // report it here too rather than letting the table imply all is well.
        StoreOutcome::Poisoned => Err(UiError::new(
            "The result cache is unusable after an internal error. Restart the app to run queries again.",
        )),
    }
}

/// The routing decisions a query makes *before* it fetches anything: which feeds
/// to hit, which statuses narrow which source, and the absolute time bounds.
///
/// Pure, so it can be tested directly. These decisions were inline in `run_query`
/// and reachable only through a wiremock round trip, which asserts on rows rather
/// than on what was actually requested — and getting one wrong is silent: the
/// query simply returns the wrong set. The `Installed`/`Failed` routing in
/// particular was a real bug (a FAILED query returned nothing, because FAILED
/// never appears in the current feed).
struct QueryPlan {
    filter: FilterParams,
    /// The operator's status selection, kept verbatim for the export provenance
    /// block. The two derived sets below are equal to it by construction, but they
    /// are `HashSet`s — unordered, and spelled in NinjaOne's wire vocabulary — so
    /// reconstructing the operator's own list from them would be both lossy and a
    /// second place to get `MANUAL` ⇄ "Pending" wrong.
    statuses: Vec<PatchStatus>,
    /// Server-side `df` for the install-history endpoints, which are fetched fresh
    /// per query. The whole-fleet caches are scoped client-side instead.
    patch_df: Option<String>,
    /// Whether any requested status is an install *result*, i.e. needs the history
    /// endpoints at all.
    want_installs: bool,
    /// Statuses that narrow the current feed (MANUAL/APPROVED/REJECTED).
    current_status_set: HashSet<&'static str>,
    /// Install statuses the operator asked for (INSTALLED and/or FAILED).
    install_status_set: HashSet<&'static str>,
    /// Pushed to the history endpoints only when exactly one install status is
    /// requested — see [`QueryPlan::build`].
    install_status: Option<&'static str>,
    include_os: bool,
    include_sw: bool,
    /// The install-history window, pushed down as `installedAfter` /
    /// `installedBefore` and re-applied client-side in [`assemble_result`].
    install_window: InstallWindow,
}

impl QueryPlan {
    fn build(
        args: PatchQueryArgs,
        install_window_days: i64,
        now: Timestamp,
    ) -> anyhow::Result<Self> {
        let mut filter = args.filter;
        // Resolve the relative first-seen window into an absolute lower bound; the
        // filter is applied client-side in build_rows, which has no clock.
        if let Some(days) = filter.detected_within_days {
            filter.detected_after =
                Some((now - crate::model::days(days.clamp(0, MAX_WINDOW_DAYS))).as_second());
        }
        let patch_df = filter.patch_filter();
        // Before any fetch, so a refused selection costs no request at all. The
        // backstop for `query_patches`' pre-check, which runs before the token.
        check_group_cap(&filter.device_group_ids).map_err(anyhow::Error::msg)?;

        // Install *results* ("Installed" and "Failed") route to the
        // `*-patch-installs` history endpoints; the rest (MANUAL/APPROVED/REJECTED)
        // narrow the current-patch feed for display. The set carries **every**
        // selected status, install results included: the spec's description says
        // the current feed holds only "patches for which there were no installation
        // attempts", but its own titles for the same endpoints are "Pending, Failed
        // and Rejected … report", and `status` there has no enum. A FAILED record
        // that does arrive in the current feed is counted against compliance by
        // `rows::is_pending`, so it must also be *visible* under the Failed
        // selection — filtering it out of the rows here left a device the rollups
        // called non-compliant with nothing on the Patches tab to show why. The set
        // only reaches `build_rows`; the rollups take the unnarrowed feed.
        let want_installs = args.statuses.iter().any(|s| s.is_install_history());
        let current_status_set: HashSet<&'static str> =
            args.statuses.iter().map(|s| s.api_value()).collect();
        let install_status_set: HashSet<&'static str> = args
            .statuses
            .iter()
            .filter(|s| s.is_install_history())
            .map(|s| s.api_value())
            .collect();
        // When exactly one install status is requested, push it to the history
        // endpoints server-side so a FAILED-only query (the failure dashboard)
        // doesn't download every successful install just to drop it. With both
        // requested we need both records, so leave it unset; the client-side
        // `install_status_set` filter in build_rows stays as a backstop either way.
        let install_status: Option<&'static str> = match install_status_set.len() {
            1 => install_status_set.iter().copied().next(),
            _ => None,
        };

        // The configured window is validated 1..=MAX_WINDOW_DAYS in save_settings;
        // clamp the optional per-query override the same way so a 0/negative
        // lookback can't invert into a future `after` bound that would match no
        // install history. The upper bound is load-bearing too: `Duration::days`
        // panics on an out-of-range day count, and a settings.json written before
        // that validation existed (or edited by hand) can still carry one.
        let days = args
            .install_after_days
            .unwrap_or(install_window_days)
            .clamp(1, MAX_WINDOW_DAYS);
        // An absolute range replaces the relative lookback rather than intersecting
        // it — see `FilterParams::installed_after`. Validated only when it can
        // matter: with no install status the window is never used, and the Filters
        // panel hides the control, so a stale range left in it must not fail a
        // Pending query with an error whose cause is off screen.
        let install_range = if want_installs {
            filter
                .install_range(now.as_second())
                .map_err(anyhow::Error::msg)?
        } else {
            None
        };
        let install_window = match install_range {
            Some(range) => InstallWindow {
                after: range.after,
                before: range.before,
                relative_days: None,
            },
            None => InstallWindow {
                after: (now - crate::model::days(days)).as_second(),
                before: None,
                relative_days: Some(days),
            },
        };

        Ok(Self {
            filter,
            statuses: args.statuses,
            patch_df,
            want_installs,
            current_status_set,
            install_status_set,
            install_status,
            include_os: args.patch_type.includes_os(),
            include_sw: args.patch_type.includes_software(),
            install_window,
        })
    }
}

/// Everything a query fetched, before scoping and joining.
struct FetchedSources {
    devices: Arc<Vec<Device>>,
    /// When the inventory was fetched; it can be older than the patch families.
    devices_fetched_at: Timestamp,
    current: CurrentPatches,
    lookups: Lookups,
    /// Every device in any selected device group; `None` when no group is selected.
    device_group_members: Option<HashSet<i64>>,
    os_installs: Vec<Patch>,
    sw_installs: Vec<Patch>,
    /// What this app has recorded about when each pending patch was first seen.
    ledger: Arc<TenantLedger>,
}

/// A completed query: its result, and the whole-fleet feeds it ran over for the
/// first-seen ledger to merge once the result wins the cache.
pub(crate) struct QueryRun {
    pub result: QueryResult,
    pub observation: Observation,
}

/// The members of every selected device group, unioned — a device in any of them
/// is in scope. Read per query, never cached: a group is a saved search whose
/// membership moves with the fleet. `None` when no group is selected.
///
/// `known` is the cached `/groups` listing. An id it does not list fails closed
/// before any request — a preset or view link can carry a group deleted since, and
/// its read would only 404. An empty listing means the lookup failed and fell back,
/// so nothing is checked: "not listed" is not "does not exist", as in the
/// frontend's `prune_unknown_ids`. The reads run [`GROUP_READ_CONCURRENCY`] at a
/// time rather than in sequence, because each is a full round trip and the query
/// waits on the slowest leg. The first failure names its group.
async fn device_group_members(
    api: &NinjaApiClient,
    known: &[DeviceGroup],
    ids: &[i64],
) -> anyhow::Result<Option<HashSet<i64>>> {
    if ids.is_empty() {
        return Ok(None);
    }
    if !known.is_empty()
        && let Some(&missing) = ids.iter().find(|&&id| !known.iter().any(|g| g.id == id))
    {
        anyhow::bail!("device group #{missing} no longer exists — remove it from the scope");
    }
    // Named from the listing when it has one: "Ring 1" says which selection failed
    // where "group 7" does not.
    let name = |id: i64| {
        known
            .iter()
            .find(|g| g.id == id && !g.name.is_empty())
            .map_or_else(|| format!("#{id}"), |g| format!("\"{}\"", g.name))
    };

    let sem = Arc::new(Semaphore::new(GROUP_READ_CONCURRENCY));
    let mut set: JoinSet<(i64, anyhow::Result<Vec<i64>>)> = JoinSet::new();
    for &id in ids {
        let (api, sem) = (api.clone(), Arc::clone(&sem));
        set.spawn(async move {
            // Never closed, so the acquire cannot fail; a closed semaphore would
            // only lift the bound, not skip the read.
            let _permit = sem.acquire_owned().await;
            (id, api.device_group_members(id).await)
        });
    }
    let mut members = HashSet::new();
    // Returning early drops the set, which aborts the reads still in flight.
    while let Some(joined) = set.join_next().await {
        let (id, read) = joined.context("a device group read task failed")?;
        let read = read
            .with_context(|| format!("couldn't read the members of device group {}", name(id)))?;
        members.extend(read);
    }
    Ok(Some(members))
}

/// Runs an uncached leg of [`run_query`] unless a cache leg has already failed.
///
/// The query fails at that point whatever this leg returns, so letting a
/// minutes-long install-history pull finish only delays the error the operator
/// sees. A `watch` rather than a `Notify`, because `wait_for` reads the current
/// value first: a failure flagged before this leg starts waiting is not missed.
/// The cancellation error itself is never shown — the cache leg's error is
/// surfaced first.
async fn unless_fleet_failed<T>(
    failed: &watch::Receiver<bool>,
    leg: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    let mut failed = failed.clone();
    tokio::select! {
        r = leg => r,
        // A dropped sender (`Err`) disables this branch rather than cancelling.
        Ok(_) = failed.wait_for(|&f| f) => Err(anyhow::anyhow!("cancelled: a fleet fetch failed")),
    }
}

/// The fetch→scope→join→rollup core of [`query_patches`], split out so it can be
/// driven in tests against a mock NinjaOne server without a Tauri `AppHandle`/`State`.
///
/// `lookups`, `devices_fut`, `current_fut` and `ledger_fut` are taken as *futures*
/// (not resolved values) so the cached-or-fetched org/location/role lookups, the
/// whole-fleet device inventory, the whole-fleet current patches and the first-seen
/// ledger all resolve concurrently with the per-query install-history fetch — a
/// cache hit resolves its future instantly.
/// `query_patches` passes the `AppState` cache accessors; a test passes ready values.
/// The whole-fleet devices and current patches are then scoped to the requested
/// identity facets **client-side** (so a re-filter needs no refetch). `progress` (the
/// UI sink, keyed by stage) and `now` (the clock, for the first-seen and install
/// windows, SLA aging, and `generated_at`) are injected so the
/// caller owns both.
#[allow(clippy::too_many_arguments)]
async fn run_query<L, D, C, G>(
    api: &NinjaApiClient,
    lookups: L,
    devices_fut: D,
    current_fut: C,
    ledger_fut: G,
    exploits: ExploitSnapshot,
    install_window_days: i64,
    sla: SlaPolicy,
    instance: String,
    args: PatchQueryArgs,
    now: Timestamp,
    slice_plan: Option<SlicePlan>,
    progress: &(dyn Fn(&'static str, usize, Option<usize>) + Send + Sync),
) -> anyhow::Result<QueryRun>
where
    L: std::future::Future<Output = anyhow::Result<Lookups>>,
    D: std::future::Future<Output = anyhow::Result<(Arc<Vec<Device>>, Timestamp)>>,
    C: std::future::Future<Output = anyhow::Result<CurrentPatches>>,
    G: std::future::Future<Output = anyhow::Result<Arc<TenantLedger>>>,
{
    let plan = QueryPlan::build(args, install_window_days, now)?;

    // The cached whole-fleet devices/current-patches (futures), the lookups, and the
    // per-query install history are all independent — resolve them concurrently so
    // latency is the slowest call, not the sum. The install fetch resolves to empty
    // when no install status / matching family is requested.
    let p_os_inst = |n: usize, total: Option<usize>| progress("osInstalls", n, total);
    let p_sw_inst = |n: usize, total: Option<usize>| progress("swInstalls", n, total);
    let slice_plan = slice_plan.as_ref();
    let patch_df_ref = plan.patch_df.as_deref();
    let fetch_started = std::time::Instant::now();

    // `join!`, not `try_join!`. `try_join!` drops the other futures the moment one
    // returns `Err`, and the two most expensive legs here — the whole-fleet device
    // inventory and the whole-fleet current-patch feeds — are the ones that populate
    // the long-lived caches. A transient failure on the *per-query* install-history
    // pull therefore cancelled minutes of sequential cursor paging before it could
    // reach its cache, so the retry started cold and hit exactly the same odds
    // again. Letting every leg finish means the query still fails (the `?`s below
    // are unchanged), but the fleet caches are warm for the retry. The reverse does
    // not hold: the uncached legs (group members, install history) fill no cache, so
    // once a devices, current-patch or lookup leg has failed they are abandoned via
    // `fleet_failed` rather than left running for minutes before the error surfaces.
    let (fleet_failed_tx, fleet_failed) = watch::channel(false);
    let flag_failure = |failed: bool| {
        if failed {
            fleet_failed_tx.send_replace(true);
        }
    };
    let (devices, current, lookup_leg, ledger, os_installs, sw_installs) = tokio::join!(
        async {
            let r = devices_fut.await;
            flag_failure(r.is_err());
            r
        },
        async {
            let r = current_fut.await;
            flag_failure(r.is_err());
            r
        },
        // The group reads wait for the lookups so the selection can be checked
        // against `/groups` before any request is spent on it. When the lookups are
        // warm they resolve at once and this costs nothing; on a cold lookup cache
        // the group reads start one lookup round trip later.
        async {
            let lookups = lookups.await;
            flag_failure(lookups.is_err());
            let lookups = lookups?;
            let members = unless_fleet_failed(
                &fleet_failed,
                device_group_members(api, &lookups.device_groups, &plan.filter.device_group_ids),
            )
            .await;
            anyhow::Ok((lookups, members))
        },
        ledger_fut,
        unless_fleet_failed(&fleet_failed, async {
            if plan.want_installs && plan.include_os {
                api.fleet_os_patch_installs(
                    patch_df_ref,
                    plan.install_status,
                    plan.install_window.after,
                    plan.install_window.before,
                    slice_plan,
                    Some(&p_os_inst as &ProgressFn),
                )
                .await
            } else {
                Ok(Vec::new())
            }
        }),
        unless_fleet_failed(&fleet_failed, async {
            if plan.want_installs && plan.include_sw {
                api.fleet_software_patch_installs(
                    patch_df_ref,
                    plan.install_status,
                    plan.install_window.after,
                    plan.install_window.before,
                    slice_plan,
                    Some(&p_sw_inst as &ProgressFn),
                )
                .await
            } else {
                Ok(Vec::new())
            }
        }),
    );
    // Surfaced in the same order `try_join!` would have, so the operator sees the
    // same first error; the difference is only that the siblings were allowed to
    // finish and cache.
    let (devices, devices_fetched_at) = devices?;
    let current = current?;
    let (lookups, group_members) = lookup_leg?;
    let device_group_members = group_members?;
    let ledger = ledger?;
    let os_installs = os_installs?;
    let sw_installs = sw_installs?;

    // Fetches done; the rest is the in-memory scope + join/rollup.
    let fetch_ms = fetch_started.elapsed().as_millis();
    progress("joining", 0, None);
    // Only the families this query asked for: a family left cached from an earlier
    // query is merged by the query that next asks for it.
    let observed = |included: bool, rows: &Arc<Vec<Patch>>, at: Option<Timestamp>, scoped| {
        included.then_some(at).flatten().map(|at| FeedObservation {
            patches: Arc::clone(rows),
            at,
            scoped,
        })
    };
    let observation = Observation {
        devices: Arc::clone(&devices),
        os: observed(
            plan.include_os,
            &current.os,
            current.os_fetched_at,
            current.os_scoped,
        ),
        sw: observed(
            plan.include_sw,
            &current.sw,
            current.sw_fetched_at,
            current.sw_scoped,
        ),
    };
    let src = FetchedSources {
        devices,
        devices_fetched_at,
        current,
        lookups,
        device_group_members,
        os_installs,
        sw_installs,
        ledger,
    };
    // Off the async runtime. This is the one genuinely CPU-bound stretch in the
    // command — scoping the whole-fleet caches, joining every patch to its device,
    // sorting the row set and computing six rollups over it — and on a large fleet it
    // runs for seconds with no `.await` in it. Left inline it held a tokio worker for
    // that whole time, stalling unrelated IPC commands and the job poller. Everything
    // it needs is owned and `Send`, so moving it is just a `spawn_blocking`.
    let assemble_started = std::time::Instant::now();
    let result = tauri::async_runtime::spawn_blocking(move || {
        assemble_result(&plan, src, &exploits, sla, instance, now)
    })
    .await
    .context("join/rollup task failed")?;
    // Fetch (a cache hit reads as ~0) and assembly side by side, with the row count
    // they produced; `query stored` in `query_patches` adds the diff, and `query
    // persisted` (`PersistGate::queue`) the saves that follow it.
    tracing::info!(
        rows = result.rows.len(),
        fetch_ms,
        assemble_ms = assemble_started.elapsed().as_millis(),
        "query assembled"
    );
    Ok(QueryRun {
        result,
        observation,
    })
}

/// One current-feed record's view. A pending record is dated by the earlier of
/// NinjaOne's time and this app's own first observation (`crate::first_seen`); only
/// pending records are looked up, since only their age is measured.
fn dated<'p>(p: &'p Patch, ledger: &mut Resolver<'_>) -> PatchRecord<'p> {
    let r = PatchRecord::vendor(p);
    if r.pending {
        r.observed(ledger.first_observed(p))
    } else {
        r
    }
}

/// Scopes the whole-fleet caches client-side, joins devices to patches, and
/// computes every rollup. No I/O — everything it needs has already been fetched.
fn assemble_result(
    plan: &QueryPlan,
    src: FetchedSources,
    exploits: &ExploitSnapshot,
    sla: SlaPolicy,
    instance: String,
    now: Timestamp,
) -> QueryResult {
    let maps = LookupMaps::build(
        &src.lookups.orgs,
        &src.lookups.locations,
        &src.lookups.roles,
        &src.lookups.device_groups,
    );

    // Scope the whole-fleet caches to the selected identity facets (org/location/
    // role/group/class) client-side — this is what makes a re-filter a no-refetch
    // operation, replacing the old per-query device/patch `df`. `devices_by_id` then
    // holds only in-scope devices, so every downstream rollup is scoped through it.
    // One prepared filter for the whole assembly: it lowers the text needles and
    // parses the severities once, and it is what both the device scoping below and
    // the row join use — so a device the scope excludes cannot reappear as a row.
    let prepared = plan
        .filter
        .prepare()
        .with_device_group_members(src.device_group_members.as_ref());
    let has_scope = prepared.has_scope();
    let scoped_devices: Vec<&Device> = src
        .devices
        .iter()
        .filter(|d| prepared.device_allowed(d))
        .collect();
    let devices_by_id: HashMap<i64, &Device> = scoped_devices.iter().map(|d| (d.id, *d)).collect();

    // Narrow the cached current patches to the same scope and the requested families.
    // With no identity scope every patch is kept (orphans included, as before); with
    // a scope, only patches whose device is in the scoped set survive.
    //
    // These **borrow** from the `Arc` cache rather than cloning out of it. A whole-fleet
    // third-party feed runs to six figures, and each `Patch` owns five `Option<String>`s,
    // so cloning the scoped subset cost millions of allocations per query for data the
    // cache already owns and outlives.
    //
    // One `PatchRecord` view per scoped current patch, OS first: every rollup and both
    // row sources read it, so each record's effective first seen, severity and pending
    // verdict are worked out once. A view is a pointer and three small fields, not a
    // copy of the patch.
    let in_scope = |p: &Patch| {
        !has_scope
            || p.device_id
                .is_some_and(|id| devices_by_id.contains_key(&id))
    };
    let os_family: &[Patch] = if plan.include_os {
        &src.current.os
    } else {
        &[]
    };
    let sw_family: &[Patch] = if plan.include_sw {
        &src.current.sw
    } else {
        &[]
    };
    let mut os_ledger = src.ledger.resolver(Family::Os);
    let mut sw_ledger = src.ledger.resolver(Family::Software);
    let mut current: Vec<PatchRecord<'_>> = os_family
        .iter()
        .filter(|p| in_scope(p))
        .map(|p| dated(p, &mut os_ledger))
        .collect();
    let os_count = current.len();
    current.extend(
        sw_family
            .iter()
            .filter(|p| in_scope(p))
            .map(|p| dated(p, &mut sw_ledger)),
    );
    let (scoped_os_current, scoped_sw_current) = current.split_at(os_count);
    // Counts only: whether NinjaOne populates `releaseDate` decides how far SLA ages
    // move off first seen, and the owner reads that from this line.
    let pending_records = current.iter().filter(|r| r.pending).count();
    let with_release_date = current
        .iter()
        .filter(|r| r.pending && r.released.is_some())
        .count();
    // The second count is what decides the run's history method: only a record aged
    // from its release date moved an SLA figure.
    let aged_from_release = PatchRecord::count_aged_from_release(&current);
    tracing::info!(
        pending_records,
        with_release_date,
        aged_from_release,
        "pending patch records carrying a release date, and of those aged from it"
    );
    // Counts only, for the same reason: whether NinjaOne populates `rebootRequired`
    // decides how much of the Reboot Expected column is its answer rather than an estimate.
    let with_reboot_flag = current
        .iter()
        .filter(|r| r.pending && r.patch.reboot_required.is_some())
        .count();
    tracing::info!(
        pending_records,
        with_reboot_flag,
        "pending patch records carrying a reboot flag"
    );

    // Build detail rows from the scoped current families plus the install history.
    //
    // The lookback window is re-applied here rather than trusted to the server. The
    // `installedAfter` parameter is typed only as `string` in the spec with no stated
    // format; Unix seconds is what the widely used community client sends and what
    // this app has always sent, but nothing in the response says whether the bound
    // was honored, and the exports print "Install history since <date>" on the
    // strength of it. Undated records are kept: the window cannot prove them out.
    // Both bounds, for the same reason: `installedBefore` is as unspecified as
    // `installedAfter`, and a custom range's export prints its end date too.
    let window = plan.install_window;
    let within_window = |p: &&Patch| {
        p.installed_at().is_none_or(|t| {
            let t = t.as_second();
            t >= window.after && window.before.is_none_or(|b| t <= b)
        })
    };
    let os_install_refs: Vec<&Patch> = src.os_installs.iter().filter(within_window).collect();
    let sw_install_refs: Vec<&Patch> = src.sw_installs.iter().filter(within_window).collect();
    // Install-history records keep NinjaOne's own time: they are not in the current
    // feed, so nothing else could date them.
    let os_install_records = PatchRecord::vendor_all(&os_install_refs);
    let sw_install_records = PatchRecord::vendor_all(&sw_install_refs);
    let mut rows = {
        let mut sources = vec![
            // A current-feed record that omits its status is pending by construction
            // (see `rows::is_pending`), and every rollup counts it that way. The
            // override labels it MANUAL so the row join agrees: it matches the
            // Pending selection and renders as PENDING. With no override it fell
            // through the status filter and never became a row, so the Compliance
            // sheet counted patches the Patches sheet could not show.
            PatchSource {
                records: scoped_os_current,
                type_label: OS_TYPE_LABEL,
                status_override: Some(PatchStatus::Pending.api_value()),
                status_filter: Some(&plan.current_status_set),
            },
            PatchSource {
                records: scoped_sw_current,
                type_label: SOFTWARE_TYPE_LABEL,
                status_override: Some(PatchStatus::Pending.api_value()),
                status_filter: Some(&plan.current_status_set),
            },
        ];
        if plan.want_installs {
            // The install endpoints return both successful and failed records, so
            // narrow each to the requested install statuses; the override labels a
            // record that omits its own status.
            //
            // That label is the pushed-down status when there is one. `status` is not
            // required on an install record, and hardcoding INSTALLED meant that on a
            // FAILED-only query — where the server has already filtered to failures —
            // an untyped record was labelled INSTALLED and then dropped by the
            // client-side FAILED backstop. The failure dashboard silently lost rows,
            // and the wiremock fixtures always set an explicit status, so nothing
            // caught it. With both statuses requested nothing has been narrowed, so
            // INSTALLED stays the default.
            let install_label = plan
                .install_status
                .unwrap_or(PatchStatus::Installed.api_value());
            sources.push(PatchSource {
                records: &os_install_records,
                type_label: OS_TYPE_LABEL,
                status_override: Some(install_label),
                status_filter: Some(&plan.install_status_set),
            });
            sources.push(PatchSource {
                records: &sw_install_records,
                type_label: SOFTWARE_TYPE_LABEL,
                status_override: Some(install_label),
                status_filter: Some(&plan.install_status_set),
            });
        }
        build_rows(&devices_by_id, &maps, &sources, &prepared)
    };
    // Before anything reads the rows, so every rollup and export sees the same marks.
    if let Some(index) = &exploits.index {
        crate::exploits::stamp_rows(&mut rows, index);
    }
    // A patch facet like the rest, but it can only be judged once the rows are
    // stamped, so it is applied here rather than in the join.
    rows.retain(|r| prepared.exploited_allowed(r.exploited_cves.as_deref()));
    // Highest severity first, then organization, then device — case-insensitive.
    crate::rows::sort_canonical(&mut rows);

    // Compliance + reboot rollups from the scoped current set.
    let cutoffs = SlaCutoffs::new(&sla, now);
    // Failed installs per device exist only when the Failed status reached the
    // history endpoints; otherwise the per-device count stays unknown (`None`), not
    // zero. Labelled the way the row join labels them — an untyped record takes the
    // pushed-down status — and over the same lookback-filtered records.
    let failed_installs: Option<Vec<&Patch>> = plan
        .install_status_set
        .contains(PatchStatus::Failed.api_value())
        .then(|| {
            let label = plan
                .install_status
                .unwrap_or(PatchStatus::Installed.api_value());
            os_install_refs
                .iter()
                .chain(&sw_install_refs)
                .copied()
                .filter(|p| p.status.as_deref().unwrap_or(label) == PatchStatus::Failed.api_value())
                .collect()
        });
    let mut summaries = build_device_summaries(
        &scoped_devices,
        &current,
        failed_installs.as_deref(),
        &cutoffs,
        &maps,
    );
    sort_device_summaries(&mut summaries);
    let compliance = build_compliance(&summaries, &current, &devices_by_id, &maps, &cutoffs);
    let compliance_total = ComplianceBucket::total(&compliance);
    let first_seen = FirstSeenTracking::build(
        &current,
        &devices_by_id,
        src.ledger.tracking_since(
            [
                (Family::Os, plan.include_os),
                (Family::Software, plan.include_sw),
            ],
            src.current.fetched_at,
        ),
    );
    let uncounted_orgs = uncounted_orgs(&summaries);
    let compliance_by_os = build_compliance_by_os(&summaries, &current, &devices_by_id, &cutoffs);
    let (worst_devices, offline_backlog) =
        build_device_backlogs(&current, &devices_by_id, &maps, &cutoffs);

    // Dashboard/failure rollups. Failures are derived from the FAILED rows already
    // joined (present only when the FAILED status was requested — no extra fetch);
    // the severity/age distributions come from the current pending backlog.
    let failures = build_failures(&rows);
    let severity_by_org = build_severity_by_org(&current, &devices_by_id, &maps);
    let age_buckets = build_age_buckets(&current, &devices_by_id, now);
    let time_to_install =
        build_time_to_install(&rows, plan.statuses.contains(&PatchStatus::Installed));
    // "Stuck" reuses the default SLA window: an approved patch still not installed
    // past the point the SLA calls overdue is the agent-trouble signal, and a second
    // knob for the same idea of "too long" would only let the two disagree. The
    // default rather than the per-band policy, because a stuck approval is an agent
    // problem whatever the patch's severity.
    let approvals = build_approval_backlog(&current, &devices_by_id, &maps, sla.default_days, now);

    let families = PatchFamilies {
        os: plan.include_os,
        software: plan.include_sw,
    };

    QueryResult {
        rows,
        devices: summaries,
        compliance,
        compliance_total,
        uncounted_orgs,
        compliance_by_os,
        failures,
        severity_by_org,
        age_buckets,
        worst_devices,
        offline_backlog,
        time_to_install,
        first_seen,
        sla_policy: sla,
        instance,
        approvals,
        devices_total: scoped_devices.len(),
        // Counted over the same scoped set the compliance rollups draw from, so the
        // two device numbers on screen are reconcilable: `devices_total` is every
        // in-scope device, and `devices_total - devices_offline` is the compliance
        // denominator.
        devices_offline: scoped_devices.iter().filter(|d| d.is_offline()).count(),
        // Online only, so the three counts reconcile: an offline switch is already
        // in `devices_offline`.
        devices_unpatchable: scoped_devices
            .iter()
            .filter(|d| !d.is_offline() && !d.is_patchable())
            .count(),
        patch_families: families,
        // Built from the plan the fetch ran under, so the block describes the query
        // rather than the request — including the install lookback, which is named
        // only when the status selection actually reached the history endpoints.
        scope: build_query_scope(
            &plan.filter,
            &maps,
            families,
            &plan.statuses,
            plan.want_installs.then_some(plan.install_window),
        ),
        // Needs the stored snapshot, so `query_patches` fills it after the join.
        changes: Default::default(),
        sla_aged_from_release: aged_from_release,
        generated_at: now.strftime("%Y-%m-%d %H:%M:%S UTC").to_string(),
        // As old as the oldest input: the inventory (Needs Reboot, the offline
        // exclusion) is cached longer than the patch families and a forced refresh
        // does not shorten it, so a label that took only the families' time
        // over-promised.
        data_fetched_at: src
            .current
            .fetched_at
            .min(src.devices_fetched_at)
            .strftime("%Y-%m-%d %H:%M:%S UTC")
            .to_string(),
        exploit_data: exploits.status.clone(),
    }
}

/// Serves one page of detail rows from the cached query result so the frontend can
/// page through a large fleet without receiving every row over IPC. `sort` re-orders
/// the view per request (the cached rows keep their canonical order). Returns an
/// empty page when there is no cached result or the offset is past the end.
///
/// All three paging commands treat a cache miss the same way — an empty page, not an
/// error. A miss is a normal transient: a tenant switch, a sign-out, or a superseded
/// query can all retire the cache while a page request is in flight, and none of them
/// is something the operator did wrong. `get_patch_groups` used to error here, which
/// toasted "Run a query before grouping" at someone who had just switched instance.
/// The frontend renders its own "Run a query" empty state from the absence of a
/// result, so the error carried no information the UI lacked.
#[tauri::command]
pub async fn get_patch_rows(
    state: State<'_, AppState>,
    offset: usize,
    limit: usize,
    sort: Option<RowSort>,
) -> Result<Vec<PatchRow>, UiError> {
    // Only a result belonging to the current tenant is read (a tenant switch reads
    // as empty). The sort order is memoized, so paging through a sorted view costs
    // one sweep rather than one per page.
    let limit = clamp_page(limit);
    let Some(sort) = sort else {
        // Cache order: a handle, then a slice of at most `limit` rows with the lock
        // already released.
        return Ok(state
            .current_result_handle()?
            .map(|result| page_rows(&result.rows, None, offset, limit))
            .unwrap_or_default());
    };
    let Some(Memo { result, memo }) = state.sort_memo(sort)? else {
        return Ok(Vec::new());
    };
    let order = match memo {
        Some(order) => order,
        None => {
            // The first request for a sort pays one full sweep over every cached
            // row — CPU-bound, so off the runtime, and with the result mutex
            // released (the memo read above held it for two `Arc` bumps). It used
            // to run inside that mutex on an async worker, stalling every other
            // paging command, the export and unrelated IPC for its duration.
            let rows = Arc::clone(&result);
            let order = Arc::new(
                tokio::task::spawn_blocking(move || sort_order(&rows.rows, sort))
                    .await
                    .map_err(|e| UiError::new(format!("sorting the rows panicked: {e}")))?,
            );
            // Kept only if this is still the cached result; either way this page is
            // served from the rows the order was built over.
            state.store_sort_memo(&result, sort, Arc::clone(&order));
            order
        }
    };
    Ok(page_rows(&result.rows, Some(&order), offset, limit))
}

/// Serves one page of **group headers** over the same cached rows `get_patch_rows`
/// pages. Grouping happens backend-side for the same reason sorting does: the
/// frontend only ever holds one page, so it cannot group a fleet it hasn't seen.
///
/// Returns headers only. A patch group can span the whole fleet (one Chrome update
/// covers every device), so its members stay off the wire until expanded.
#[tauri::command]
pub async fn get_patch_groups(
    state: State<'_, AppState>,
    group_by: GroupBy,
    offset: usize,
    limit: usize,
) -> Result<GroupPage, UiError> {
    // Empty on a miss, matching `get_patch_rows` / `get_patch_group_members` — see
    // the note on `get_patch_rows`.
    // Through the memo, so the whole grouping is built once per `group_by` rather
    // than on every page request.
    let limit = clamp_page(limit);
    let Some(Memo { result, memo }) = state.group_memo(group_by)? else {
        return Ok(GroupPage::default());
    };
    let groups = match memo {
        Some(groups) => groups,
        None => {
            // Same two-phase shape as `get_patch_rows`: build off the runtime with
            // the lock released, keep it only if the result is still current.
            let rows = Arc::clone(&result);
            let groups = Arc::new(
                tokio::task::spawn_blocking(move || build_groups(&rows.rows, group_by))
                    .await
                    .map_err(|e| UiError::new(format!("grouping the rows panicked: {e}")))?,
            );
            state.store_group_memo(&result, group_by, Arc::clone(&groups));
            groups
        }
    };
    Ok(slice_groups(&groups, offset, limit))
}

/// Serves one page of a single group's member rows. `key` is the opaque
/// `PatchGroup.key` the frontend was handed, so no per-request state is kept
/// backend-side and a stale key simply matches nothing.
#[tauri::command]
pub async fn get_patch_group_members(
    state: State<'_, AppState>,
    group_by: GroupBy,
    key: String,
    offset: usize,
    limit: usize,
) -> Result<Vec<PatchRow>, UiError> {
    let Some(result) = state.current_result_handle()? else {
        return Ok(Vec::new());
    };
    // A member lookup scans every cached row for the key, so it runs off the runtime
    // on a handle rather than under the result mutex.
    let limit = clamp_page(limit);
    tokio::task::spawn_blocking(move || {
        group_member_page(&result.rows, group_by, &key, offset, limit)
    })
    .await
    .map_err(|e| UiError::new(format!("reading the group's rows panicked: {e}")))
}

/// Devices one [`selection_status`] call may probe, and ticked keys across them.
///
/// Far above any selection the UI builds (a dispatch is capped at a few hundred
/// devices); they bound what a hand-built call can make the backend scan, and a
/// call past them is refused rather than truncated — a prune must not read a
/// partial answer as "gone".
const MAX_SELECTION_PROBES: usize = 10_000;
const MAX_SELECTION_KEYS: usize = 200_000;

/// Answers the post-refresh selection prune from the cached result: for each probed
/// device, whether it is still in scope, offline, flagged for reboot, and which of
/// its ticked patch keys still name a row ([`crate::rows::selection_status`]).
/// Empty on a cache miss, like the paging commands — the caller keeps its selection.
#[tauri::command]
pub async fn selection_status(
    state: State<'_, AppState>,
    probes: Vec<SelectionProbe>,
) -> Result<Vec<SelectionStatus>, UiError> {
    let keys: usize = probes.iter().map(|p| p.keys.len()).sum();
    if probes.len() > MAX_SELECTION_PROBES || keys > MAX_SELECTION_KEYS {
        return Err(UiError::new(format!(
            "too large a selection to re-check ({} devices, {keys} patches)",
            probes.len()
        )));
    }
    let Some(result) = state.current_result_handle()? else {
        return Ok(Vec::new());
    };
    tokio::task::spawn_blocking(move || {
        crate::rows::selection_status(&result.rows, &result.devices, &probes)
    })
    .await
    .map_err(|e| UiError::new(format!("re-checking the selection panicked: {e}")))
}

/// One page of the devices flagged for reboot — the Needs Reboot tab's pages past
/// the first, which the summary carries, and every page once the list is sorted
/// (`rows::reboot_page`; with no `sort`, the summary's order). Empty on a cache
/// miss, like the other paging commands.
#[tauri::command]
pub fn get_reboot_devices(
    state: State<'_, AppState>,
    offset: usize,
    limit: usize,
    sort: Option<RebootSort>,
) -> Result<Vec<DeviceSummary>, UiError> {
    let Some(result) = state.current_result_handle()? else {
        return Ok(Vec::new());
    };
    Ok(reboot_page(
        &result.devices,
        sort,
        offset,
        clamp_page(limit),
    ))
}

/// Serves the device drill-down — one device's facts, its per-device rollup and up
/// to [`MAX_PAGE_LIMIT`] of its detail rows — from the cached result. Read-only.
///
/// `None` on a cache miss, like the paging commands: the drill-down is a view over
/// the rows already on screen, and a tenant switch or superseded query retiring
/// them is not something to toast about. The scan over every cached row runs on the
/// blocking pool against a handle, not under the result mutex.
#[tauri::command]
pub async fn device_detail(
    state: State<'_, AppState>,
    device_id: i64,
) -> Result<Option<DeviceDetail>, UiError> {
    let Some(result) = state.current_result_handle()? else {
        return Ok(None);
    };
    tokio::task::spawn_blocking(move || {
        crate::rows::device_detail(&result, device_id, MAX_PAGE_LIMIT)
    })
    .await
    .map_err(|e| UiError::new(format!("reading the device's rows panicked: {e}")))
}

#[cfg(test)]
mod tests;
