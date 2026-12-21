//! IPC surface for device actions.
//!
//! The flow is deliberately two-step. `plan_action` reports exactly what would
//! happen — which devices, which are skipped and why, what will restart, and the
//! literal `parameters` string — and issues a single-use confirmation token bound
//! to that request. `run_action` re-plans from scratch and refuses to dispatch
//! unless the token still matches, so a tampered device list or a dialog left open
//! too long fails closed.
//!
//! Every guardrail is enforced here rather than in the webview: a stale or
//! modified frontend must not be able to talk the backend into a wider blast
//! radius than Settings allows.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tracing::{info, warn};

use crate::actions::{
    ActionKind, ActionPlan, JobReport, JobRequest, JobState, RebootChoice, audit, fmt_ts,
};
use crate::error::UiError;
use crate::model::{AutomationScript, RebootMode};
use crate::state::{AppState, BatchTakeover};

mod confirm;
mod dispatch;
mod plan;
mod poller;

use confirm::{confirm_dispatch, random_token};
use dispatch::{DispatchContext, action_detail, dispatch_batch, invalidate_after};
use plan::{PlannedAction, build_plan, typed_parameters};
use poller::spawn_job_poller;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRequest {
    pub kind: ActionKind,
    pub device_ids: Vec<i64>,
    /// KBs (OS) or product titles (software) for a script that accepts an allow
    /// list, keyed by the device that gets them. Ignored by the native endpoints,
    /// which have no per-patch variant.
    ///
    /// A device is sent only the patches ticked *on it*. This replaced a batch-wide
    /// `targets: Vec<String>` that handed every device the union of the selection, so
    /// a device received KBs it did not have and the operator's "install this patch
    /// on that device" became "install every selected patch everywhere" — invisible
    /// in the confirmation dialog, since the one parameter string it showed looked
    /// correct for whichever device you checked it against. Don't reintroduce a
    /// batch-wide list; a genuinely uniform string is what `parameters` is for.
    #[serde(default)]
    pub device_targets: HashMap<i64, Vec<String>>,
    #[serde(default)]
    pub script_id: Option<i64>,
    #[serde(default)]
    pub script_uid: Option<String>,
    #[serde(default)]
    pub script_name: Option<String>,
    /// Forwarded to NinjaOne verbatim and shown character-for-character in the
    /// confirmation dialog. Honored only for `Script` (see `typed_parameters`); when
    /// absent, each device's string is composed from its `device_targets` +
    /// `reboot` + `dry_run`.
    #[serde(default)]
    pub parameters: Option<String>,
    #[serde(default)]
    pub run_as: Option<String>,
    #[serde(default)]
    pub reboot: RebootChoice,
    #[serde(default)]
    pub reboot_mode: Option<RebootMode>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub include_offline: bool,
    #[serde(default)]
    pub override_window: bool,
    #[serde(default)]
    pub dry_run: bool,
    /// Echoed back from `plan_action`.
    #[serde(default)]
    pub confirm_token: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionBatch {
    pub batch_id: u64,
    pub dispatched: usize,
    pub skipped: usize,
    pub jobs: Vec<JobReport>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSummary {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub language: Option<String>,
    pub operating_systems: Vec<String>,
    /// See [`AutomationScript::accepts_kb_allow_list`] — gates whether the UI may
    /// offer per-KB targeting for this script.
    pub accepts_kb_allow_list: bool,
    /// See [`AutomationScript::accepts_dry_run`] — whether a dry run of this script
    /// is honest. `plan()` refuses one otherwise; this lets the UI say so up front.
    pub accepts_dry_run: bool,
}

/// What one device's scripts may run as. Both lists come from NinjaOne, so the
/// Run-as choice can only name something that device reported.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunAsOptions {
    /// `runAs` role strings, sent verbatim.
    pub roles: Vec<String>,
    /// Stored credentials, which `runAs` takes as the credential id in a string.
    pub credentials: Vec<RunAsCredential>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunAsCredential {
    pub id: i64,
    pub name: String,
}

/// The `action:progress` payload. Crate-visible for the same reason as
/// `patches::QueryProgressEvent`: the IPC fixture is the only test of its shape.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActionProgressEvent {
    pub(crate) batch_id: u64,
    /// `dispatching` | `dispatched` | `polling` | `settled`
    pub(crate) stage: &'static str,
    pub(crate) dispatched: usize,
    pub(crate) total: usize,
    /// Rows whose state changed since the last event; empty on a pure stage tick.
    pub(crate) jobs: Vec<JobReport>,
}

const SESSION_CHANGED_WHILE_PLANNING: &str = "You signed in again or switched instance while this \
     plan was being prepared, so it was not approved. Plan the action again.";

fn emit_progress(app: &AppHandle, ev: ActionProgressEvent) {
    let _ = app.emit("action:progress", ev);
}

/// Guardrails 1 and 2: the feature must be switched on, and the current grant must
/// actually carry `management`. Checked per command so a stale frontend cannot
/// bypass either.
fn require_actions_enabled(state: &AppState) -> Result<(), UiError> {
    if !state.settings_snapshot().actions.enabled {
        return Err(UiError::new(
            "Patch actions are disabled. Enable them in Settings → Patch actions.",
        ));
    }
    match state.auth.management_grant() {
        Some(true) => Ok(()),
        Some(false) => Err(UiError::new(
            "Your NinjaOne sign-in is read-only. Choose Re-authorize to grant the Management \
             scope, which patch actions require.",
        )),
        None => Err(UiError::new(
            "Could not confirm that your NinjaOne sign-in grants the Management scope. \
             Re-authorize to be sure patch actions will be accepted.",
        )),
    }
}

/// Reports what an action would do, without doing it.
#[tauri::command]
pub async fn plan_action(
    state: State<'_, AppState>,
    request: ActionRequest,
) -> Result<ActionPlan, UiError> {
    require_actions_enabled(&state)?;
    // Before the plan's fetches: the token must be stamped for the session the plan
    // was built in, not whichever one is current when they return.
    let session = state.job_session();
    let planned = build_plan(&state, &request).await?;
    // Bound to the devices this plan shows as eligible, not only to the request: the
    // re-plan at Run must find the same ones (see `confirm::request_hash`).
    let binding = planned.binding(&request);
    let mut plan = planned.plan;

    // A blocked plan has nothing to confirm, so it gets no token. Scans are not
    // mutating and skip confirmation entirely.
    if !plan.is_blocked() && request.kind.is_mutating() {
        let token = random_token();
        if !state.store_pending_confirm(&session, token.clone(), binding) {
            return Err(UiError::new(SESSION_CHANGED_WHILE_PLANNING));
        }
        plan.confirm_token = Some(token);
    }
    Ok(plan)
}

/// Dispatches an action to every eligible device.
#[tauri::command]
pub async fn run_action(
    state: State<'_, AppState>,
    app: AppHandle,
    request: ActionRequest,
) -> Result<ActionBatch, UiError> {
    require_actions_enabled(&state)?;
    // Before the re-plan's fetches, for the reason `plan_action` gives: every store
    // this dispatch makes, and every send, belongs to the session it started in.
    let session = state.job_session();

    // Re-plan rather than trusting anything the frontend computed.
    let planned = build_plan(&state, &request).await?;
    if planned.plan.is_blocked() {
        return Err(UiError::new(planned.plan.blockers.join(" ")));
    }
    // Dispatches to the re-plan's eligible devices, so the token must vouch for
    // exactly those: a device skipped at review that has since come online is refused
    // here, not sent an action the dialog said it would not get.
    confirm_dispatch(&state, &request, &planned)?;

    let PlannedAction {
        plan: p,
        parameters,
        script,
        run_as,
    } = planned;

    let settings = state.settings_snapshot();
    // What each job records for a later retry, built before `run_as` is flattened:
    // a native endpoint's `None` must stay `None` there, not become `""`.
    let job_requests: BTreeMap<i64, JobRequest> = p
        .eligible
        .iter()
        .map(|t| t.device_id)
        .chain(p.skipped.iter().map(|s| s.device_id))
        .map(|id| (id, job_request(&request, run_as.as_deref(), id)))
        .collect();
    // The identity the approval was bound to — never re-read from Settings here. The
    // native endpoints take none.
    let run_as = run_as.unwrap_or_default();
    let detail = action_detail(&request, script.as_ref());

    let (batch_id, id_base) = state.next_job_ids(p.eligible.len() + p.skipped.len());
    let now = Timestamp::now();
    let mut jobs: Vec<JobReport> = Vec::with_capacity(p.eligible.len() + p.skipped.len());

    // Skipped targets are recorded as rows too, so the Jobs tab shows the *whole*
    // truth about a batch rather than quietly dropping devices.
    for (i, s) in p.skipped.iter().enumerate() {
        jobs.push(JobReport {
            id: id_base + p.eligible.len() as u64 + i as u64,
            batch_id,
            device_id: s.device_id,
            device_name: s.device_name.clone(),
            organization: String::new(),
            kind: request.kind,
            detail: detail.clone(),
            dry_run: request.dry_run,
            state: JobState::Skipped(s.reason.clone()),
            dispatched_at: fmt_ts(now),
            dispatched_ts: now.as_second(),
            finished_at: Some(fmt_ts(now)),
            duration_seconds: Some(0),
            activity_id: None,
            series_uid: None,
            exit_code: None,
            request: job_requests.get(&s.device_id).cloned(),
        });
    }

    // `dispatch_batch` announces the batch ("dispatching 0/total") itself; this
    // emitted the identical event just before it.
    // Everything that does not vary per device is built once and shared, so a
    // 25-device batch stops re-cloning the script ref, run-as identity, parameter
    // string, detail line, instance URL and client id 25 times over.
    let still_current: dispatch::SessionCheck = {
        let app = app.clone();
        let session = session.clone();
        Arc::new(move || app.state::<AppState>().job_session_is_current(&session))
    };
    let guard = dispatch::send_guard(
        Arc::clone(&still_current),
        {
            let app = app.clone();
            // The live settings, not this batch's snapshot, which cannot see the
            // switch turned off mid-batch.
            move || app.state::<AppState>().settings_snapshot().actions.enabled
        },
        dispatch::send_window(request.kind, p.window_overridden, &settings.actions),
        jiff::ZonedDateTime::now,
    );
    let ctx = Arc::new(DispatchContext {
        api: state.api.with_send_guard(Arc::clone(&guard)),
        kind: request.kind,
        script,
        run_as,
        parameters,
        reason: request.reason.clone().unwrap_or_default(),
        reboot_mode: request.reboot_mode.unwrap_or(RebootMode::Normal),
        dry_run: request.dry_run,
        window_overridden: p.window_overridden,
        detail: detail.clone(),
        instance: settings.instance_base_url.clone(),
        client_id: settings.client_id.clone(),
        confirm_prefix: request
            .confirm_token
            .as_deref()
            .map(|t| t.chars().take(8).collect::<String>()),
        batch_id,
        id_base,
        job_requests,
        still_current,
        guard,
        tracker: state.dispatch_tracker(batch_id),
    });

    let (dispatched, batch) = dispatch_batch(
        &app,
        ctx,
        &p.eligible,
        settings.actions.concurrency.clamp(1, 16),
    )
    .await;
    jobs.extend(dispatched);

    // One write for the batch: what each send came back with, for every device
    // whose verdict is still to come. A job rejected at the send already has its
    // closing record (`dispatch_one`).
    audit::record_off_runtime(
        jobs.iter()
            .filter(|j| matches!(j.state, JobState::Running | JobState::Unknown(_)))
            .map(|j| {
                audit::AuditEntry::sent(
                    j,
                    settings.instance_base_url.clone(),
                    settings.client_id.clone(),
                )
            })
            .collect(),
    )
    .await;

    let (live, skipped) = batch_counts(&jobs);
    let takeover = state.take_over_batch(batch, &session, jobs.clone());
    if takeover != BatchTakeover::Stored {
        // Nothing of this batch is recorded, invalidated or polled in the session
        // that replaced it. The devices that were sent it still did act, which is
        // what the opening audit records already say.
        warn!(
            batch_id,
            sent = live,
            "session ended mid-dispatch; batch not recorded"
        );
        // No poller will settle these now, so their opening records are closed here,
        // unless the app is closing and its exit already did.
        if takeover == BatchTakeover::SessionEnded {
            audit::record_off_runtime(session.unresolved_closings(&jobs)).await;
        }
        return Err(UiError::coded(
            crate::error::ERR_PARTIAL_DISPATCH,
            format!(
                "You signed in again or switched instance while this batch was dispatching. {live} \
             device(s) had already been sent the action; any still queued were not. The action \
             audit log records each one."
            ),
        ));
    }

    if live > 0 {
        invalidate_after(request.kind, request.dry_run, &state);
    }

    info!(
        batch_id,
        kind = ?request.kind,
        dispatched = live,
        skipped,
        dry_run = request.dry_run,
        "action batch dispatched"
    );
    emit_progress(
        &app,
        ActionProgressEvent {
            batch_id,
            stage: "dispatched",
            dispatched: live,
            total: live,
            jobs: Vec::new(),
        },
    );

    spawn_job_poller(&app);

    Ok(ActionBatch {
        batch_id,
        dispatched: live,
        skipped,
        jobs,
    })
}

/// How many of a batch's devices were `(dispatched, skipped)`, from what each job
/// came to rather than from the plan.
///
/// Dispatched is what NinjaOne took, or may have taken: a job it refused at the send
/// is already `Failed` and changed nothing on the device. Counting those announced a
/// batch of 403s as a success and invalidated the patch cache over it. Skipped takes
/// in the devices the send guard stopped as well as the plan's own: counted from the
/// plan, a batch the maintenance window closed on reported no skips at all.
fn batch_counts(jobs: &[JobReport]) -> (usize, usize) {
    let count = |of: fn(&JobState) -> bool| jobs.iter().filter(|j| of(&j.state)).count();
    (
        count(|s| matches!(s, JobState::Running | JobState::Unknown(_))),
        count(|s| matches!(s, JobState::Skipped(_))),
    )
}

/// The slice of `req` one device's job keeps so the Jobs tab can rebuild it for a
/// retry (see [`JobRequest`]). `run_as` is the *resolved* identity the approval bound.
///
/// Destructures the request exhaustively, like `request_hash`, so a new
/// `ActionRequest` field is a compile error here until someone decides whether a
/// retry carries it.
fn job_request(req: &ActionRequest, run_as: Option<&str>, device_id: i64) -> JobRequest {
    let ActionRequest {
        kind: _,
        device_ids: _,
        device_targets,
        script_id,
        script_uid,
        script_name,
        // Only the verbatim string a `Script` actually sends; a composed one is
        // rebuilt from `targets` by the re-plan.
        parameters: _,
        // The resolved value is passed in instead.
        run_as: _,
        reboot,
        reboot_mode,
        reason,
        include_offline,
        // Re-evaluated at retry time, never inherited — see `JobRequest`.
        override_window: _,
        // On the `JobReport` itself.
        dry_run: _,
        confirm_token: _,
    } = req;
    JobRequest {
        script_id: *script_id,
        script_uid: script_uid.clone(),
        script_name: script_name.clone(),
        parameters: typed_parameters(req).map(str::to_string),
        run_as: run_as.map(str::to_string),
        reboot: *reboot,
        reboot_mode: *reboot_mode,
        reason: reason.clone(),
        include_offline: *include_offline,
        // Only what was composed into the device's parameters. A typed string is
        // sent verbatim and a native endpoint takes none, so targets recorded for
        // either were never sent, and the Jobs tab listed them as if they had been.
        targets: if req.kind.runs_a_script() && typed_parameters(req).is_none() {
            device_targets.get(&device_id).cloned().unwrap_or_default()
        } else {
            Vec::new()
        },
    }
}

#[tauri::command]
pub fn list_jobs(state: State<'_, AppState>) -> Vec<JobReport> {
    state.jobs_snapshot()
}

#[tauri::command]
pub fn clear_jobs(state: State<'_, AppState>) -> Vec<JobReport> {
    // Settled rows only — the session-ending `AppState::clear_jobs` would also cancel
    // a batch still dispatching. Returns what is left, the jobs still in flight.
    state.clear_job_history();
    state.jobs_snapshot()
}

/// The tenant's automation-script library, projected for the picker.
#[tauri::command]
pub async fn list_scripts(state: State<'_, AppState>) -> Result<Vec<ScriptSummary>, UiError> {
    require_actions_enabled(&state)?;
    let scripts = state
        .api
        .automation_scripts()
        .await
        .map_err(UiError::from)?;
    // NinjaOne keeps deactivated entries in the library but won't run them, so
    // offering one would produce a dispatch that silently does nothing. An entry
    // with no `active` field at all is treated as usable.
    Ok(scripts
        .iter()
        .filter(|s| s.active.unwrap_or(true))
        .map(summarize)
        .collect())
}

fn summarize(s: &AutomationScript) -> ScriptSummary {
    ScriptSummary {
        id: s.id,
        name: s
            .name
            .clone()
            .unwrap_or_else(|| format!("Script #{}", s.id)),
        description: s.description.clone(),
        language: s.language.clone(),
        operating_systems: s.operating_systems.clone(),
        accepts_kb_allow_list: s.accepts_kb_allow_list(),
        accepts_dry_run: s.accepts_dry_run(),
    }
}

/// Credential roles and stored credentials this device will accept for `runAs`.
///
/// The spec describes `runAs` only as "Credential role/identifier". That a stored
/// credential is selected by its id as a string (`runAs: "26"`) is documented by
/// the community NinjaOne PowerShell module
/// (<https://docs.homotechsual.dev/modules/ninjaone/commandlets/invoke/script-or-action/>),
/// alongside the roles `system`, `loggedonuser`, `SR_LOCAL_ADMINISTRATOR`,
/// `SR_DOMAIN_ADMINISTRATOR`, `SR_MAC_SCRIPT` and `SR_LINUX_SCRIPT`.
#[tauri::command]
pub async fn list_run_as_options(
    state: State<'_, AppState>,
    device_id: i64,
) -> Result<RunAsOptions, UiError> {
    require_actions_enabled(&state)?;
    let opts = state
        .api
        .device_scripting_options(device_id)
        .await
        .map_err(UiError::from)?;
    let creds = opts.credentials;
    Ok(RunAsOptions {
        roles: creds.roles,
        credentials: creds
            .credentials
            .into_iter()
            .map(|c| RunAsCredential {
                id: c.id,
                name: c
                    .name
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| format!("Credential #{}", c.id)),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests;
