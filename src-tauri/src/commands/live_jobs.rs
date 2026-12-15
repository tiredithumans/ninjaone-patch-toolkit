//! Live NinjaOne job status: what NinjaOne reports running on the devices in the
//! current result, for display beside them. Read-only. A dispatched action still
//! resolves from `/activities` alone (`commands::actions::poller`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::Timestamp;
use reqwest::StatusCode;
use serde::Serialize;
use tauri::State;

use crate::api::NinjaApiClient;
use crate::error::UiError;
use crate::model::RunningJob;
use crate::rows::DeviceSummary;
use crate::state::AppState;

/// The job types shown: the ones patching operations start or wait on. Monitoring,
/// antivirus, remote-control and backup jobs run all day on a healthy fleet, and
/// marking every device "job running" because of them would hide the one patch run
/// worth seeing.
pub const PATCH_OPS_JOB_TYPES: [&str; 6] = [
    "PATCH_MANAGEMENT",
    "SOFTWARE_PATCH_MANAGEMENT",
    "SCRIPTING",
    "ACTION",
    "ACTIONSET",
    "SYSTEM",
];

/// `jobStatus` values that mean the job is over. `/jobs` lists running jobs, but a
/// job that just ended can still be listed, and calling it "running" would be wrong.
const FINISHED_STATUSES: [&str; 3] = ["COMPLETED", "CANCELLED", "SUPERSEDED"];

/// One running job on an in-scope device, labelled for display.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningJobRow {
    /// NinjaOne's job uid (the activity series uid).
    pub uid: Option<String>,
    pub device_id: i64,
    pub device_name: String,
    pub organization: String,
    /// [`job_type_label`] of `jobType`.
    pub job_type: String,
    /// [`job_status_label`] of `jobStatus`.
    pub status: String,
    /// The job's `subject`, or its `message` when it has none.
    pub detail: Option<String>,
    /// The policy or configuration element that started it.
    pub source_name: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
}

/// What NinjaOne reported running, and when it was asked.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningJobs {
    pub fetched_at: String,
    pub jobs: Vec<RunningJobRow>,
}

/// The operator-facing name of a `jobType`; a value this build does not know reads
/// as itself.
pub fn job_type_label(raw: &str) -> String {
    match raw {
        "PATCH_MANAGEMENT" => "OS patching",
        "SOFTWARE_PATCH_MANAGEMENT" => "Software patching",
        "SCRIPTING" => "Script",
        "ACTION" => "Action",
        "ACTIONSET" => "Action set",
        "SYSTEM" => "System",
        other => other,
    }
    .to_string()
}

/// The operator-facing name of a `jobStatus`; a value this build does not know reads
/// as itself.
pub fn job_status_label(raw: &str) -> String {
    match raw {
        "START_REQUESTED" => "Starting",
        "STARTED" => "Started",
        "IN_PROCESS" => "In progress",
        "WAITING_FOR_USER_RESPONSE" => "Waiting for user",
        "CANCEL_REQUESTED" => "Cancelling",
        other => other,
    }
    .to_string()
}

fn fmt_time(at: Option<Timestamp>) -> Option<String> {
    at.map(|t| t.strftime("%Y-%m-%d %H:%M UTC").to_string())
}

/// The running patch-ops jobs on `devices` (the current result's in-scope devices),
/// labelled from them and ordered by device, then oldest first.
///
/// Joined through an id map. Each job used to scan `devices` for its own, so a patch
/// window — tens of thousands of running jobs over a fleet of as many devices — cost
/// on the order of a billion comparisons, on every 30-second read.
pub fn running_job_rows(jobs: Vec<RunningJob>, devices: &[DeviceSummary]) -> Vec<RunningJobRow> {
    let mut by_id: HashMap<i64, &DeviceSummary> = HashMap::with_capacity(devices.len());
    for device in devices {
        // The first device with an id wins, as the scan it replaced found it.
        by_id.entry(device.device_id).or_insert(device);
    }
    let mut rows: Vec<RunningJobRow> = jobs
        .into_iter()
        .filter(|j| {
            j.job_type
                .as_deref()
                .is_some_and(|t| PATCH_OPS_JOB_TYPES.contains(&t))
                && !j
                    .job_status
                    .as_deref()
                    .is_some_and(|s| FINISHED_STATUSES.contains(&s))
        })
        .filter_map(|j| {
            let device = *by_id.get(&j.device_id?)?;
            Some(RunningJobRow {
                uid: j.uid.clone(),
                device_id: device.device_id,
                device_name: device.device_name.clone(),
                organization: device.organization.clone(),
                job_type: job_type_label(j.job_type.as_deref().unwrap_or_default()),
                status: job_status_label(j.job_status.as_deref().unwrap_or("Running")),
                detail: j
                    .subject
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| j.message.clone().filter(|m| !m.trim().is_empty())),
                source_name: j.source_name.clone().filter(|s| !s.trim().is_empty()),
                started_at: fmt_time(j.started_at()),
                updated_at: fmt_time(j.updated_at()),
            })
        })
        .collect();
    // Each key built once per row, not twice per comparison.
    rows.sort_by_cached_key(|r| (r.device_name.to_lowercase(), r.started_at.clone()));
    rows
}

/// Reads the running jobs under the result's device scope, when it has one the
/// `df` grammar can spell, and the whole tenant's otherwise.
///
/// `/jobs` used to be read whole on every poll — twice a minute while a result is
/// on screen, each job carrying a full node record — and then cut down to the
/// result's devices here. A result scoped to one organization now asks for that
/// organization's jobs. The join in [`running_job_rows`] is unchanged, so the
/// filter is only ever a saving.
///
/// The spec declares `df` on this endpoint and nothing about its grammar there. If
/// NinjaOne refuses the clause (a `400`), the read is repeated unfiltered and
/// `refused` remembers not to send one again this launch: the display must not go
/// dark over an optimization.
async fn scoped_running_jobs(
    api: &NinjaApiClient,
    df: Option<&str>,
    refused: &AtomicBool,
) -> anyhow::Result<Vec<RunningJob>> {
    let df = df.filter(|_| !refused.load(Ordering::Relaxed));
    match api.running_jobs(df).await {
        Err(err)
            if df.is_some() && crate::api::status_of(&err) == Some(StatusCode::BAD_REQUEST) =>
        {
            tracing::warn!(
                error = format!("{err:#}").as_str(),
                "NinjaOne refused the device filter on /jobs; reading the whole list from now on"
            );
            refused.store(true, Ordering::Relaxed);
            api.running_jobs(None).await
        }
        other => other,
    }
}

/// The patch-ops jobs NinjaOne reports running on the current result's devices.
/// Empty when there is no result to scope to, like the paging commands.
///
/// The result is read again after the fetch: a sign-out or tenant switch while it
/// was in flight clears the result, and the jobs are then dropped rather than
/// labelled with the previous tenant's devices.
#[tauri::command]
pub async fn list_running_jobs(state: State<'_, AppState>) -> Result<RunningJobs, UiError> {
    let fetched_at = Timestamp::now()
        .strftime("%Y-%m-%d %H:%M:%S UTC")
        .to_string();
    let Some(scoped_to) = state.current_result_handle()? else {
        return Ok(RunningJobs {
            fetched_at,
            jobs: Vec::new(),
        });
    };
    let jobs = scoped_running_jobs(
        &state.api,
        scoped_to.scope.device_df.as_deref(),
        &state.jobs_df_refused,
    )
    .await
    .map_err(UiError::from)?;
    drop(scoped_to);
    let jobs = match state.current_result_handle()? {
        // Off the runtime, like the decode before it: a patch window's join and sort
        // are tens of thousands of rows.
        Some(result) => {
            tokio::task::spawn_blocking(move || running_job_rows(jobs, &result.devices))
                .await
                .map_err(|e| UiError::new(format!("the running-jobs join failed: {e}")))?
        }
        None => Vec::new(),
    };
    Ok(RunningJobs { fetched_at, jobs })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(device_id: i64, job_type: &str, status: &str) -> RunningJob {
        RunningJob {
            uid: Some(format!("uid-{device_id}-{job_type}")),
            device_id: Some(device_id),
            job_type: Some(job_type.into()),
            job_status: Some(status.into()),
            subject: None,
            message: Some("Installing updates".into()),
            source_name: Some("Patch window".into()),
            create_time: Some(1_782_480_000.0),
            update_time: None,
        }
    }

    fn device(id: i64, name: &str) -> DeviceSummary {
        DeviceSummary {
            device_id: id,
            device_name: name.into(),
            organization: "Contoso".into(),
            location: None,
            device_role: None,
            os_name: None,
            node_class: None,
            needs_reboot: false,
            reboot_reason: None,
            offline: false,
            pending_count: 0,
            rollup_scope: crate::rows::RollupScope::Included,
            pending_by_severity: Default::default(),
            past_sla: 0,
            urgent_past_sla: 0,
            failed_installs: None,
            last_contact: None,
            last_contact_ts: None,
            vulnerabilities: None,
        }
    }

    /// Only patch-ops jobs that are still running, on devices in the result, are
    /// listed — named from the result, labelled for reading.
    #[test]
    fn only_running_patch_jobs_on_in_scope_devices_are_listed() {
        let devices = [device(10, "web-01"), device(20, "db-01")];
        let rows = running_job_rows(
            vec![
                job(10, "PATCH_MANAGEMENT", "IN_PROCESS"),
                job(10, "MONITOR", "TRIGGERED"),
                job(20, "SCRIPTING", "COMPLETED"),
                job(20, "SYSTEM", "NEW_STATUS"),
                job(99, "PATCH_MANAGEMENT", "STARTED"),
            ],
            &devices,
        );
        let seen: Vec<(&str, &str, &str)> = rows
            .iter()
            .map(|r| {
                (
                    r.device_name.as_str(),
                    r.job_type.as_str(),
                    r.status.as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("db-01", "System", "NEW_STATUS"),
                ("web-01", "OS patching", "In progress")
            ]
        );
        assert_eq!(rows[1].detail.as_deref(), Some("Installing updates"));
        assert_eq!(rows[1].started_at.as_deref(), Some("2026-06-26 13:20 UTC"));
    }

    /// The join goes through an id map: across a large fleet every job lands on its
    /// own device, several jobs on one device each get a row (oldest first), a job
    /// with no device id or an out-of-scope one is dropped, and a repeated device id
    /// keeps the first device, as the scan it replaced did.
    #[test]
    fn jobs_join_to_their_devices_by_id() {
        let mut devices: Vec<DeviceSummary> = (1..=5_000)
            .map(|id| device(id, &format!("srv-{id:05}")))
            .collect();
        devices.push(device(42, "a-later-duplicate"));
        let mut later = job(42, "SCRIPTING", "STARTED");
        later.create_time = Some(1_782_490_000.0);
        let mut no_device = job(7, "PATCH_MANAGEMENT", "STARTED");
        no_device.device_id = None;
        let rows = running_job_rows(
            vec![
                later,
                job(4_999, "SOFTWARE_PATCH_MANAGEMENT", "IN_PROCESS"),
                job(42, "PATCH_MANAGEMENT", "IN_PROCESS"),
                no_device,
                job(6_000, "PATCH_MANAGEMENT", "IN_PROCESS"),
            ],
            &devices,
        );
        let seen: Vec<(i64, &str, &str)> = rows
            .iter()
            .map(|r| (r.device_id, r.device_name.as_str(), r.job_type.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (42, "srv-00042", "OS patching"),
                (42, "srv-00042", "Script"),
                (4_999, "srv-04999", "Software patching"),
            ]
        );
    }

    /// A `/jobs` server that refuses any `df` with a 400 when `refuses`, and
    /// otherwise answers with one job, and the `df` of every request it saw.
    async fn poll_jobs(refuses: bool, polls: usize) -> (Vec<usize>, Vec<Option<String>>, bool) {
        use wiremock::matchers::{method, path, query_param_is_missing};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let jobs = ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "uid": "a", "deviceId": 1, "jobType": "PATCH_MANAGEMENT", "jobStatus": "IN_PROCESS" }
        ]));
        if refuses {
            Mock::given(method("GET"))
                .and(path("/api/v2/jobs"))
                .and(query_param_is_missing("df"))
                .respond_with(jobs)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/v2/jobs"))
                .respond_with(ResponseTemplate::new(400).set_body_string("Invalid device filter"))
                .mount(&server)
                .await;
        } else {
            Mock::given(method("GET"))
                .and(path("/api/v2/jobs"))
                .respond_with(jobs)
                .mount(&server)
                .await;
        }
        let http = reqwest::Client::new();
        let auth = crate::auth::AuthState::seeded(http.clone(), server.uri(), "test-token");
        let api = NinjaApiClient::new(http, auth);
        let refused = AtomicBool::new(false);
        let mut read = Vec::new();
        for _ in 0..polls {
            read.push(
                scoped_running_jobs(&api, Some("org=5"), &refused)
                    .await
                    .expect("the jobs are read")
                    .len(),
            );
        }
        let sent = server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .map(|r| {
                r.url
                    .query_pairs()
                    .find(|(k, _)| k == "df")
                    .map(|(_, v)| v.into_owned())
            })
            .collect();
        (read, sent, refused.load(Ordering::Relaxed))
    }

    /// A result scoped to an organization asks NinjaOne for that organization's
    /// jobs, on every poll, instead of the whole tenant's.
    #[tokio::test]
    async fn the_jobs_poll_asks_only_for_the_results_scope() {
        let (read, sent, refused) = poll_jobs(false, 2).await;
        assert_eq!(read, [1, 1]);
        assert_eq!(sent, [Some("org=5".to_string()), Some("org=5".to_string())]);
        assert!(!refused);
    }

    /// The spec does not say what `df` grammar `/jobs` takes. If NinjaOne refuses the
    /// clause, the same poll is answered unfiltered and no later one sends a filter:
    /// the display must not go dark, or pay a refused request twice a minute, over
    /// an optimization.
    #[tokio::test]
    async fn a_refused_jobs_filter_falls_back_to_the_whole_list_for_good() {
        let (read, sent, refused) = poll_jobs(true, 2).await;
        assert_eq!(read, [1, 1], "both polls still list the job");
        assert_eq!(sent, [Some("org=5".to_string()), None, None]);
        assert!(refused);
    }
}
