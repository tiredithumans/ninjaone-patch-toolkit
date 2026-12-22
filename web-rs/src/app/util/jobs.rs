//! The Jobs list: merging live rows into it, rebuilding a failed job for a retry,
//! and what "still in flight" means for the controls that must wait for dispatched
//! work to settle.

use std::collections::BTreeMap;

use super::{count_of, group_thousands};
use crate::types::{ActionKind, ActionRequest, JobReport, JobRequest, JobState};

/// Upserts `incoming` into `jobs` by job id: a known id is replaced in place (the
/// row arrives already advanced), an unknown one is appended — except that a row
/// already in a terminal state is never replaced by a non-terminal one.
///
/// Every writer goes through this — the `action:progress` listener, the
/// `run_action` response and `refresh_jobs`, whose store lacks a batch's rows until
/// the batch ends — because they race. Dispatch emits a batch's rows over
/// the event while the response is still in flight, so an append-only response
/// handler listed every job twice on the Jobs tab. And the response is a snapshot
/// of the batch as the POSTs returned: should a poller event that already settled
/// a job land first, replaying the snapshot would roll that row back — and the
/// poller never re-sends a job it considers finished, so the row would stay
/// "Running" until a manual refresh.
pub(crate) fn merge_jobs(jobs: &mut Vec<JobReport>, incoming: impl IntoIterator<Item = JobReport>) {
    for job in incoming {
        match jobs.iter_mut().find(|j| j.id == job.id) {
            Some(slot) if slot.state.is_terminal() && !job.state.is_terminal() => {}
            Some(slot) => *slot = job,
            None => jobs.push(job),
        }
    }
}

/// How far a batch being sent has got. `done` counts the devices dealt with: sent,
/// rejected or skipped, so it is never called "sent".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SendProgress {
    pub done: usize,
    pub total: usize,
}

/// Where the `run_action` call in flight stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RunPhase {
    /// No call in flight, or its session ended (`clear_session`). Planning and
    /// re-planning are this too: they send nothing.
    #[default]
    Idle,
    /// Called, and nothing sent that we know of: the backend re-plans and can still
    /// refuse, so the confirmation stays open to show why.
    Checking,
    /// The batch is going out and the confirmation is closed.
    Sending(SendProgress),
    /// The batch has ended; its reply is on the way.
    Sent,
}

impl RunPhase {
    /// The phase after one `action:progress` event. Only the dispatch stages of a
    /// call in flight move it. The poller's `polling` / `settled` ticks keep
    /// arriving while any earlier batch is unsettled, and an event can land after
    /// the reply it raced, when it must not start a counter nothing would end.
    pub(crate) fn after_event(self, stage: &str, done: usize, total: usize) -> Self {
        match (self, stage) {
            (Self::Checking | Self::Sending(_), "dispatching") => {
                Self::Sending(SendProgress { done, total })
            }
            (Self::Checking | Self::Sending(_), "dispatched") => Self::Sent,
            _ => self,
        }
    }

    /// Whether this call's confirmation is still open. False for `Idle`: the session
    /// ended and closed it, and what is on screen now is not this call's to reset.
    pub(crate) fn confirmation_open(self) -> bool {
        self == Self::Checking
    }

    pub(crate) fn progress(self) -> Option<SendProgress> {
        match self {
            Self::Sending(p) => Some(p),
            _ => None,
        }
    }
}

/// What became of a `run_action` call that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunFailure {
    /// Refused before anything was sent. Stays in the confirmation, with Re-plan.
    Refused,
    /// The session ended mid-batch; the backend's message says what was sent.
    Partial,
    /// The batch went out; only its reply failed to decode.
    Unreadable,
    /// The session ended here while the call was out, so nothing on screen can say
    /// whether anything was sent.
    SessionEnded,
    /// It failed after sending had started.
    MidSend,
}

/// Sorts a failed `run_action`. Only [`RunFailure::Refused`] may reach the
/// confirmation: its way forward is Re-plan, and after any other failure devices
/// may already have acted, so a re-plan would send to them again. Nor would the
/// error be seen there, since the confirmation closes once sending starts.
pub(crate) fn run_failure(code: Option<&str>, phase: RunPhase, session_ended: bool) -> RunFailure {
    match code {
        Some(crate::types::ERR_PARTIAL_DISPATCH) => RunFailure::Partial,
        Some(crate::types::ERR_REPLY_UNREADABLE) => RunFailure::Unreadable,
        _ if session_ended => RunFailure::SessionEnded,
        _ if phase.confirmation_open() => RunFailure::Refused,
        _ => RunFailure::MidSend,
    }
}

/// The error toast for a failed `run_action`, or the dialog's text when it was
/// refused.
pub(crate) fn run_failure_message(failure: RunFailure, message: &str) -> String {
    match failure {
        RunFailure::Refused | RunFailure::Partial => message.to_string(),
        RunFailure::Unreadable => format!(
            "Dispatched, but the reply could not be read ({message}). Check Jobs before sending \
             again."
        ),
        RunFailure::SessionEnded => format!(
            "Your session ended before this action was confirmed as sent ({message}). Check the \
             audit trail in Jobs before sending again."
        ),
        RunFailure::MidSend => format!(
            "Sending stopped with an error, and some devices may already have been sent the \
             action ({message}). Check Jobs before sending again."
        ),
    }
}

/// The toast when a batch's reply lands after its session ended here: its rows
/// belong to that session, so they are not listed.
pub(crate) fn sent_in_ended_session_message(dispatched: usize) -> String {
    let sent = if dispatched == 0 {
        "Nothing was sent".to_string()
    } else {
        format!(
            "It was sent to {}",
            count_of(dispatched, "device", "devices")
        )
    };
    format!(
        "Your session ended as an action finished sending. {sent}; the audit trail in Jobs records \
         each device."
    )
}

/// The Jobs tab's line while a batch is being sent, and how to stop the rest.
pub(crate) fn sending_note(p: SendProgress, actions_on: bool) -> String {
    let so_far = format!(
        "Sending to {}: {} done.",
        count_of(p.total, "device", "devices"),
        group_thousands(p.done)
    );
    if actions_on {
        format!("{so_far} Turning off Patch actions in Settings stops the devices not sent yet.")
    } else {
        format!("{so_far} Patch actions are off, so the devices not sent yet are skipped.")
    }
}

/// The action bar's version, where the space is short.
pub(crate) fn sending_short(p: SendProgress) -> String {
    format!(
        "Sending {} of {}…",
        group_thousands(p.done),
        group_thousands(p.total)
    )
}

/// The "Clear finished" button's tooltip: what it does, or why it waits.
pub(crate) fn clear_finished_title(sending: bool) -> &'static str {
    if sending {
        "Available once the current batch has been sent."
    } else {
        "Removes finished jobs from this session's list. Jobs still running stay until they \
         finish. The audit trail below is permanent and is not affected."
    }
}

/// Said once to a screen reader as sending starts. It takes only the total, so it
/// cannot change (and be read out again) with every device.
pub(crate) fn sending_announcement(total: usize) -> String {
    format!(
        "Sending to {}. The Jobs tab shows the progress.",
        count_of(total, "device", "devices")
    )
}

/// The Jobs tab's text while it lists nothing. "No actions dispatched yet" would
/// contradict the line above it while the first devices are being sent.
pub(crate) fn no_jobs_text(sending: bool) -> &'static str {
    if sending {
        "Each device is listed here once it has been dealt with."
    } else {
        "No actions dispatched yet. Select patch rows on the Patches tab (or devices on the Needs \
         Reboot tab), then choose an action from the bar above the table."
    }
}

/// Why Sign out asks for a second click, or `None` when it need not: the jobs that
/// would no longer be tracked and the devices of a batch still being sent. "Up to",
/// because a request already on its way is not recalled.
pub(crate) fn sign_out_warning(in_flight: usize, sending: Option<SendProgress>) -> Option<String> {
    let unsent = sending.map_or(0, |p| p.total.saturating_sub(p.done));
    let jobs = count_of(in_flight, "job", "jobs");
    let devices = count_of(unsent, "device", "devices");
    let what = match (in_flight > 0, unsent > 0) {
        (false, false) => return None,
        (true, false) => format!("{jobs} still running will stop being tracked"),
        (false, true) => format!("Up to {devices} not sent yet will be skipped"),
        (true, true) => format!(
            "{jobs} still running will stop being tracked, and up to {devices} not sent yet will \
             be skipped"
        ),
    };
    Some(format!("{what} — sign out anyway?"))
}

/// What a Jobs-table row is keyed on: the job id plus every field a later report
/// for that job can change (status, exit code, duration, correlators, whether a
/// retry can be rebuilt). A keyed list builds a row's cells once per key, so a
/// progress event re-renders only the rows it actually advanced — the rest keep
/// their DOM and any keyboard focus. The other columns are fixed at dispatch.
pub(crate) type JobRowKey = (
    u64,
    String,
    Option<i32>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    bool,
);

pub(crate) fn job_row_key(job: &JobReport) -> JobRowKey {
    (
        job.id,
        // The label is distinct per variant and carries its message, so it also
        // decides the status pill's class.
        job.state.label(),
        job.exit_code,
        job.duration_seconds,
        job.activity_id,
        job.series_uid.clone(),
        job.request.is_some(),
    )
}

/// How many jobs have not reached a terminal state (queued, running, or still being
/// resolved after an ambiguous dispatch).
pub(crate) fn jobs_in_flight(jobs: &[JobReport]) -> usize {
    jobs.iter().filter(|j| !j.state.is_terminal()).count()
}

/// Why "Update & restart" must wait, or `None` when it may run.
///
/// The install relaunches the app, which kills the backend's job poller mid-flight:
/// a dispatch in progress would lose the devices it had not reached yet, and the
/// jobs already sent would never be resolved on this session's Jobs tab.
pub(crate) fn update_blocked_reason(dispatching: bool, in_flight: usize) -> Option<String> {
    if dispatching {
        return Some("An action is being dispatched — update once it has gone out.".to_string());
    }
    if in_flight > 0 {
        return Some(format!(
            "{in_flight} dispatched job(s) are still running — update once they finish, or \
             their results will not be tracked."
        ));
    }
    None
}

/// Why this job has no Retry, or `None` when it may be retried.
///
/// Only a **definite** failure qualifies. `Unknown` means the dispatch may have
/// reached the device — a timeout or a 5xx after send — and replaying it is exactly
/// what `ReplaySafety::ActOnce` exists to refuse: a second reboot, or a script run
/// twice. A job still in flight, or one that succeeded, has nothing to retry.
pub(crate) fn retry_blocked_reason(job: &JobReport) -> Option<String> {
    match &job.state {
        JobState::Failed(_) if job.request.is_some() => None,
        JobState::Failed(_) => {
            Some("This job did not record what it was sent, so it cannot be rebuilt.".into())
        }
        JobState::Unknown(_) => Some(
            "The outcome is unknown — the action may already have run on the device, so it is \
             never replayed. Check the device in NinjaOne first."
                .into(),
        ),
        JobState::TimedOut => Some(
            "NinjaOne never reported how this ended — the action may still have run on the \
             device, so it is never replayed. Check the device in NinjaOne first."
                .into(),
        ),
        JobState::Skipped(_) => Some(
            "Nothing was sent to this device. Select it again to plan a fresh dispatch.".into(),
        ),
        _ => Some("Only a failed job can be retried.".into()),
    }
}

/// What the Retry cell says when there is no Retry button: why a settled job will
/// not be retried and what to do instead, `None` while a job is still in flight, once
/// it completed, or when it can be retried. An empty cell beside a red "Timed out"
/// read as a missing button, and a reason kept in a tooltip was out of reach of a
/// keyboard, so the cell prints all of it.
pub(crate) fn retry_cell_note(job: &JobReport) -> Option<&'static str> {
    match job.state {
        JobState::Failed(_) if job.request.is_some() => None,
        JobState::Failed(_) => Some("Not retried: what it was sent was not recorded."),
        JobState::Unknown(_) | JobState::TimedOut => {
            Some("Not retried: it may have run. Check the device in NinjaOne.")
        }
        JobState::Skipped(_) => Some("Not sent. Select the device again to send it."),
        JobState::Queued | JobState::Running | JobState::Completed => None,
    }
}

/// A Jobs row's Status cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JobStatusText {
    /// The pill: the state, with a reason only when it is a word or two.
    pub pill: String,
    /// The reason, wrapped under the pill.
    pub note: Option<String>,
    /// The backend's whole message, behind "Details". Only for a failed request,
    /// whose method and URL say nothing an operator can act on.
    pub details: Option<String>,
}

/// The longest reason the pill itself carries: "FAILURE", "exit 1".
const PILL_REASON_CHARS: usize = 24;

/// Splits a job's state into the parts its Status cell shows. A refused request
/// arrives as `POST https://… failed (400 Bad Request): {json}`; printed on one line
/// it pushed Exit, Duration and the Retry button out of the window.
pub(crate) fn job_status_text(state: &JobState) -> JobStatusText {
    let (word, reason) = match state {
        JobState::Failed(m) => ("Failed", m),
        JobState::Unknown(m) => ("Unknown", m),
        JobState::Skipped(m) => ("Skipped", m),
        JobState::Queued | JobState::Running | JobState::Completed | JobState::TimedOut => {
            return JobStatusText {
                pill: state.label(),
                note: None,
                details: None,
            };
        }
    };
    let reason = reason.trim();
    if let Some((status, why)) = refused_request(reason) {
        return JobStatusText {
            pill: format!("{word} ({status})"),
            note: why,
            details: Some(reason.to_string()),
        };
    }
    if reason.is_empty() {
        return JobStatusText {
            pill: word.to_string(),
            note: None,
            details: None,
        };
    }
    if reason.chars().count() <= PILL_REASON_CHARS {
        return JobStatusText {
            pill: format!("{word}: {reason}"),
            note: None,
            details: None,
        };
    }
    JobStatusText {
        pill: word.to_string(),
        note: Some(sentence_case(reason)),
        details: None,
    }
}

/// The backend words a reason to follow "Skipped: "; on its own line it starts one.
fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The status code and NinjaOne's own reason out of the backend's
/// `{method} {url} failed ({status}): {body}`, or `None` for any other message. The
/// reason is the body's message and its result code, the body itself when it is
/// short text, and `None` when it says nothing.
fn refused_request(message: &str) -> Option<(String, Option<String>)> {
    let (request, rest) = message.split_once(" failed (")?;
    if !request.contains("://") {
        return None;
    }
    let (status, body) = rest.split_once(')')?;
    let code = status.split_whitespace().next()?;
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let body = body.trim_start_matches(':').trim();
    let why = match serde_json::from_str::<serde_json::Value>(body) {
        Ok(json) => {
            let text = |keys: &[&str]| {
                keys.iter()
                    .filter_map(|k| json.get(k).and_then(serde_json::Value::as_str))
                    .map(str::trim)
                    .find(|v| !v.is_empty())
                    .map(str::to_string)
            };
            let said = text(&["errorMessage", "message", "error"]);
            let result = text(&["resultCode"]);
            match (said, result) {
                (Some(said), Some(result)) if said != result => Some(format!("{said} ({result})")),
                (said, result) => said.or(result),
            }
        }
        Err(_) => (!body.is_empty() && body.chars().count() <= 160 && !body.starts_with('<'))
            .then(|| body.to_string()),
    };
    Some((code.to_string(), why))
}

/// The Jobs tab's second badge: what did not work and is still listed, so a batch
/// that failed while the operator was on another tab is seen without a visit. It
/// goes when the finished jobs are cleared.
pub(crate) fn jobs_failed_badge(jobs: &[JobReport]) -> Option<String> {
    let count = |pred: fn(&JobState) -> bool| jobs.iter().filter(|j| pred(&j.state)).count();
    let parts: Vec<String> = [
        (count(|s| matches!(s, JobState::Failed(_))), "failed"),
        (count(|s| matches!(s, JobState::TimedOut)), "timed out"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{} {what}", group_thousands(n)))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Rebuilds the dispatch that produced `jobs`, for their devices only.
///
/// The result is a plain `ActionRequest` with no confirm token, so a retry goes
/// through the normal plan → confirm flow: a fresh payload-bound approval, and every
/// `plan()` guardrail re-run against current state. Nothing here dispatches.
///
/// Each device gets back only its **own** targets, exactly as the original batch
/// sent them — never the union across the jobs being retried. The maintenance-window
/// override is never carried (`override_window` stays false): it was approved for
/// the original moment, not this one.
///
/// Several jobs are rebuilt into one request only if they were dispatched with the
/// same kind, dry-run flag and options — i.e. rows of one batch. Anything else is
/// refused rather than merged, since one of them would silently run with the
/// other's options.
pub(crate) fn retry_request(jobs: &[&JobReport]) -> Result<ActionRequest, String> {
    let Some(first) = jobs.first() else {
        return Err("No failed jobs to retry.".into());
    };
    for job in jobs {
        if let Some(why) = retry_blocked_reason(job) {
            return Err(format!("{}: {why}", job.device_name));
        }
    }
    // `retry_blocked_reason` has vouched for every `request` being present.
    let shared = |j: &JobReport| {
        j.request.as_ref().map(|r| JobRequest {
            targets: Vec::new(),
            ..r.clone()
        })
    };
    let base = shared(first);
    if jobs
        .iter()
        .any(|j| j.kind != first.kind || j.dry_run != first.dry_run || shared(j) != base)
    {
        return Err(
            "These jobs were dispatched with different actions or options — retry them one at \
             a time."
                .into(),
        );
    }
    let base = base.unwrap_or_default();

    let mut req = ActionRequest::new(first.kind, jobs.iter().map(|j| j.device_id).collect());
    req.device_targets = jobs
        .iter()
        .filter_map(|j| {
            let targets = &j.request.as_ref()?.targets;
            (!targets.is_empty()).then(|| (j.device_id, targets.clone()))
        })
        .collect::<BTreeMap<_, _>>();
    req.script_id = base.script_id;
    req.script_uid = base.script_uid;
    req.script_name = base.script_name;
    req.parameters = base.parameters;
    req.run_as = base.run_as;
    req.reboot = base.reboot;
    req.reboot_mode = base.reboot_mode;
    req.reason = base.reason;
    req.include_offline = base.include_offline;
    req.dry_run = first.dry_run;
    Ok(req)
}

/// A batch with more than one retryable job, for the Jobs tab's "Retry failed".
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RetryBatch {
    pub batch_id: u64,
    pub detail: String,
    pub job_ids: Vec<u64>,
}

/// Every batch holding two or more retryable jobs, newest batch first. A batch with
/// a single failure is served by that row's own Retry button.
pub(crate) fn retryable_batches(jobs: &[JobReport]) -> Vec<RetryBatch> {
    let mut by_batch: BTreeMap<u64, RetryBatch> = BTreeMap::new();
    for job in jobs.iter().filter(|j| retry_blocked_reason(j).is_none()) {
        by_batch
            .entry(job.batch_id)
            .or_insert_with(|| RetryBatch {
                batch_id: job.batch_id,
                detail: job.detail.clone(),
                job_ids: Vec::new(),
            })
            .job_ids
            .push(job.id);
    }
    by_batch
        .into_values()
        .rev()
        .filter(|b| b.job_ids.len() > 1)
        .collect()
}

/// What a job was told to install, for its Jobs row: `(short, full)`, the first
/// three targets then "and N more", with the whole list for the tooltip. `None`
/// when it was sent no list (a native endpoint, a reboot, a script sent hand-typed
/// parameters).
///
/// Selective patching is the point of the remediation kinds, and once dispatched
/// the per-device list existed only on the job's recorded request.
pub(crate) fn job_targets_summary(job: &JobReport) -> Option<(String, String)> {
    const SHOWN: usize = 3;
    let targets = &job.request.as_ref()?.targets;
    if targets.is_empty() {
        return None;
    }
    let full = targets.join(", ");
    let short = if targets.len() > SHOWN {
        format!(
            "{}, and {} more",
            targets[..SHOWN].join(", "),
            targets.len() - SHOWN
        )
    } else {
        full.clone()
    };
    Some((short, full))
}

/// What a remediation job's exit code means, `(short, long)`, from the exit-code
/// table of the toolkit's reference scripts (`remediation/README.md`, which pins
/// the same codes). `None` for other kinds, whose scripts define their own codes,
/// and for a code the reference scripts never return.
///
/// NinjaOne's v2 API returns no script output, so the code is all the Jobs tab
/// has; a bare `4` beside "Failed: FAILURE" read as a failed install.
pub(crate) fn remediation_exit_meaning(
    kind: ActionKind,
    code: i32,
) -> Option<(&'static str, &'static str)> {
    if !kind.is_remediation() {
        return None;
    }
    Some(match code {
        0 => (
            "done",
            "Every listed patch is installed or already was (on a dry run: would install or \
             already is).",
        ),
        1 => (
            "bad input",
            "The parameters were missing, malformed or empty. Nothing was changed.",
        ),
        2 => (
            "nothing matched",
            "None of the listed patches is offered to this device or installed on it.",
        ),
        3 => (
            "incomplete",
            "At least one listed patch failed, is hidden on the device, or wasn't offered.",
        ),
        4 => (
            "restart held back",
            "A restart is pending and rebootBehavior=Never held it back. For OS patches it may \
             have been pending before this run.",
        ),
        5 => (
            "environment error",
            "Windows Update was unavailable or busy, the session wasn't elevated, or the \
             install hook failed.",
        ),
        10 => (
            "no install mechanism",
            "The software script's install hook isn't implemented yet, so nothing was \
             installed. See remediation/README.md.",
        ),
        _ => return None,
    })
}

/// A dispatch the operator is told about once every one of its jobs has settled.
/// Keyed by job ids, not the backend's batch id: the poller's progress events do
/// not carry one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WatchedBatch {
    pub job_ids: Vec<u64>,
    /// What was dispatched, as the confirm dialog named it.
    pub label: String,
    pub dry_run: bool,
}

/// What to announce for a batch that has settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FinishedBatch {
    pub message: String,
    /// A device failed or timed out, or none completed: announced as an error, not
    /// in the green of a success.
    pub failed: bool,
}

/// Removes from `watched` every batch whose jobs have all settled, returning what
/// to announce for each.
///
/// "Settled" is [`JobState::is_terminal`]: an `Unknown` job is still being polled,
/// so a batch with one is not finished yet. A job no longer in the list (cleared
/// meanwhile) counts as settled and is left out of the tally; a batch none of whose
/// jobs is still listed is dropped without a word.
pub(crate) fn take_finished_batches(
    watched: &mut Vec<WatchedBatch>,
    jobs: &[JobReport],
) -> Vec<FinishedBatch> {
    let mut finished = Vec::new();
    watched.retain(|batch| {
        let listed: Vec<&JobReport> = batch
            .job_ids
            .iter()
            .filter_map(|id| jobs.iter().find(|j| j.id == *id))
            .collect();
        if listed.iter().any(|j| !j.state.is_terminal()) {
            return true;
        }
        if !listed.is_empty() {
            let ended = |pred: fn(&JobState) -> bool| listed.iter().any(|j| pred(&j.state));
            finished.push(FinishedBatch {
                message: batch_finished_message(batch, &listed),
                failed: ended(|s| matches!(s, JobState::Failed(_) | JobState::TimedOut))
                    || !ended(|s| matches!(s, JobState::Completed)),
            });
        }
        false
    });
    finished
}

fn batch_finished_message(batch: &WatchedBatch, jobs: &[&JobReport]) -> String {
    let count = |pred: fn(&JobState) -> bool| jobs.iter().filter(|j| pred(&j.state)).count();
    let tally = [
        (count(|s| matches!(s, JobState::Completed)), "completed"),
        (count(|s| matches!(s, JobState::Failed(_))), "failed"),
        (count(|s| matches!(s, JobState::TimedOut)), "timed out"),
        (count(|s| matches!(s, JobState::Skipped(_))), "not sent"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect::<Vec<_>>()
    .join(", ");
    format!(
        "{}{} finished: {tally}.",
        if batch.dry_run { "Dry run of " } else { "" },
        batch.label,
    )
}
