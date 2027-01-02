//! Joins device inventory with patch records to produce the flat per-server patch
//! rows the UI lists and the Excel exporter writes, plus the device rollups that
//! drive the reboot and compliance views.
//!
//! Adapted from `ninjaone-patch-dashboard`'s `snapshot.rs` device↔patch join.
//!
//! Split by concern: `join` (device↔patch join), `compliance` (fleet-health
//! rollups + scope note + SLA cutoffs), `rollups` (failures / severity / age
//! aggregates), `backlog` (worst devices + offline backlog), `install_time`
//! (first seen → installed), `groups` (sort / page / group), `scope` (export
//! provenance), `table` (the shared column definition), `record` (the per-record
//! view the rollups read), `reboot` (the per-patch reboot estimate), `wording` (the
//! sentences every surface prints about what a figure means). This file holds the result types every one of them feeds.

mod backlog;
mod compliance;
mod groups;
mod install_time;
mod join;
mod reboot;
mod record;
mod rollups;
mod scope;
/// Compiled by `web-rs` too; see the file's own header.
#[path = "../../../web-rs/src/shared.rs"]
mod shared;
mod table;
mod wording;

pub use backlog::*;
pub use compliance::*;
pub use groups::*;
pub use install_time::*;
pub use join::*;
pub use reboot::*;
pub use record::*;
pub use rollups::*;
pub use scope::*;
pub use shared::{
    CVE_COLUMN_NOTES, HeadlineFigure, OFFLINE_BACKLOG_NOTE, PCT_BANDS, REBOOT_COLUMN_NOTES,
    VULNERABILITY_COUNTS_NOTE, WORST_DEVICES_NOTE, cmp_ci, format_pct, median, nearest_rank,
    pct_band, product_display_name, round_pct, uncounted_orgs_note,
};
pub use table::*;
pub use wording::*;

use crate::changes::RunChanges;
use crate::model::PatchRow;
use crate::settings::SlaPolicy;
use serde::Serialize;

/// The full result of a patch query. Cached in `AppState.last_result` and read by
/// the Excel exporter; **not** sent wholesale over IPC — the frontend gets a
/// [`QuerySummary`] and pages the detail rows on demand via `get_patch_rows`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    pub rows: Vec<PatchRow>,
    pub devices: Vec<DeviceSummary>,
    pub compliance: Vec<ComplianceBucket>,
    /// The fleet-wide figures (`ComplianceBucket::total` of `compliance`) —
    /// device-weighted, labelled "All organizations".
    pub compliance_total: ComplianceBucket,
    /// Organizations in scope with no counted device ([`uncounted_orgs`]), which
    /// therefore have no row in `compliance`.
    pub uncounted_orgs: Vec<String>,
    /// Compliance grouped by OS name (the Compliance tab's "Compliance by OS").
    pub compliance_by_os: Vec<OsCompliance>,
    /// FAILED-install rollup (empty unless the FAILED status was queried).
    pub failures: Vec<FailureGroup>,
    /// Per-org pending-patch severity breakdown for the dashboard.
    pub severity_by_org: Vec<OrgSeverity>,
    /// Pending-patch age histogram for the dashboard.
    pub age_buckets: Vec<AgeBucket>,
    /// The worst online devices by pending backlog, capped.
    pub worst_devices: DeviceBacklogList,
    /// Offline devices still listed with pending records, capped.
    pub offline_backlog: DeviceBacklogList,
    /// First seen → installed, by organization and severity.
    pub time_to_install: TimeToInstall,
    /// How this result's first-seen times were arrived at (`crate::first_seen`).
    pub first_seen: FirstSeenTracking,
    /// The SLA policy the aging figures were computed under — stamped at assembly,
    /// so an export after a settings change still states the policy its numbers
    /// used.
    pub sla_policy: SlaPolicy,
    /// The NinjaOne instance the data came from, for the exports' provenance.
    /// `QueryResult`-only like [`QueryScope`]: the frontend knows its own instance.
    pub instance: String,
    /// Approval workflow totals and the devices whose approved patches are not
    /// installing. Uncapped here (the workbook lists every stuck device); the
    /// summary carries a capped copy.
    pub approvals: ApprovalBacklog,
    pub devices_total: usize,
    /// How many of `devices_total` are offline.
    ///
    /// The compliance rollups deliberately exclude offline devices from both halves
    /// of every bucket (their patch records may be out of date, so neither a count nor
    /// a zero says anything current about them) — which means the `Devices` column of the compliance
    /// table does **not** sum to `devices_total`, and used to have nothing on screen
    /// explaining the gap. Carried so the UI, the workbook and the HTML report can
    /// state the excluded population instead of leaving two different device counts
    /// side by side.
    pub devices_offline: usize,
    /// How many of `devices_total` are online but not something NinjaOne patch
    /// management covers ([`Device::is_patchable`]). Excluded from every fleet-health
    /// rollup alongside the offline devices, and counted separately so the scope
    /// note can name both: `devices_total − devices_offline − devices_unpatchable`
    /// is the compliance denominator. Counted over online devices only so the three
    /// numbers reconcile — an offline switch is in `devices_offline`, not here.
    pub devices_unpatchable: usize,
    /// Which patch families the fleet-health rollups actually cover, taken from the
    /// query's patch-type facet.
    ///
    /// The compliance/severity/age rollups are computed from the *current* patch
    /// feeds, and only the families the query asked for are fetched at all — a
    /// whole-fleet third-party feed is the largest fetch in the app, so an OS-only
    /// query does not page it. That makes "compliant" mean "no pending OS patches"
    /// on such a query, which is a defensible reading but not one the operator can
    /// infer from a bare percentage. Reported so every surface can name its scope.
    pub patch_families: PatchFamilies,
    /// The facets this result was computed under, for the exports' provenance block.
    /// `QueryResult`-only on purpose — see [`QueryScope`].
    pub scope: QueryScope,
    /// What changed since the previous comparable run (`crate::changes`). Filled in
    /// by `query_patches` after the join, since it needs the stored snapshot.
    pub changes: RunChanges,
    /// Pending records whose SLA age came from NinjaOne's release date rather than
    /// first seen ([`PatchRecord::aged_from_release`]). Backend-only: it decides the
    /// run's history method ([`crate::history::method_for`]) and is not in the summary.
    pub sla_aged_from_release: usize,
    /// When the query was computed (the join/rollup clock).
    pub generated_at: String,
    /// When the underlying whole-fleet patch data was last fetched from NinjaOne —
    /// distinct from `generated_at` because a re-filter recomputes over the cached
    /// fetch without a new round trip. Drives the UI's "patch data as of …" label.
    pub data_fetched_at: String,
    /// Whether the rows' CVE figures were filled, and from which exploit data.
    pub exploit_data: crate::exploits::ExploitDataStatus,
}

/// The lightweight view of a query returned to the frontend over IPC: the first
/// page of detail rows plus the rollups (compliance, the reboot subset, totals).
/// The remaining detail rows stay in the backend cache and are fetched a page at a
/// time, so a 10k+ row fleet doesn't serialize multiple MB of JSON into the WASM
/// webview on every query.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuerySummary {
    /// The first page of detail rows; later pages come from `get_patch_rows`.
    pub rows: Vec<PatchRow>,
    /// Total detail-row count (the table pages over this, not `rows.len()`).
    pub rows_total: usize,
    /// The first page of the devices flagged for reboot; the Needs Reboot tab pages
    /// the rest through `get_reboot_devices`. The full device list stays in the
    /// cache for export.
    ///
    /// Shipped whole, this was most of every summary on a fleet mid patch cycle:
    /// 4.9 MB of a 5.1 MB summary at 10,000 reboot-pending devices, on every query
    /// and every auto-refresh tick, decoded on the UI's only thread.
    pub reboot_devices: Vec<DeviceSummary>,
    /// Every device flagged for reboot — what the tab counts and pages over.
    pub reboot_devices_total: usize,
    pub compliance: Vec<ComplianceBucket>,
    /// See [`QueryResult::compliance_total`].
    pub compliance_total: ComplianceBucket,
    /// See [`QueryResult::uncounted_orgs`].
    pub uncounted_orgs: Vec<String>,
    /// Compliance grouped by OS name (the Compliance tab's "Compliance by OS").
    pub compliance_by_os: Vec<OsCompliance>,
    /// FAILED-install rollup, one entry per failing patch, each naming at most
    /// [`FAILURE_NAMES_SUMMARY_CAP`] of its devices (`affected_devices` still counts
    /// every one). The exports read the uncapped lists from the cache.
    pub failures: Vec<FailureGroup>,
    /// Distinct devices with at least one failed install ([`count_failing_devices`]),
    /// counted here because the capped name lists no longer can be.
    pub failing_devices: usize,
    /// Per-org pending-patch severity breakdown for the dashboard charts.
    pub severity_by_org: Vec<OrgSeverity>,
    /// Pending-patch age histogram for the dashboard charts.
    pub age_buckets: Vec<AgeBucket>,
    /// See [`QueryResult::worst_devices`].
    pub worst_devices: DeviceBacklogList,
    /// See [`QueryResult::offline_backlog`].
    pub offline_backlog: DeviceBacklogList,
    /// See [`QueryResult::time_to_install`].
    pub time_to_install: TimeToInstall,
    /// See [`QueryResult::first_seen`].
    pub first_seen: FirstSeenTracking,
    /// See [`QueryResult::sla_policy`]. The Compliance tab states it, since the
    /// policy in Settings may have changed since this result was computed.
    pub sla_policy: SlaPolicy,
    /// Approval workflow totals and the oldest [`STUCK_DEVICES_SUMMARY_CAP`] stuck
    /// devices (the totals still count every one).
    pub approvals: ApprovalBacklog,
    pub devices_total: usize,
    /// How many of `devices_total` are offline.
    ///
    /// The compliance rollups deliberately exclude offline devices from both halves
    /// of every bucket (their patch records may be out of date, so neither a count nor
    /// a zero says anything current about them) — which means the `Devices` column of the compliance
    /// table does **not** sum to `devices_total`, and used to have nothing on screen
    /// explaining the gap. Carried so the UI, the workbook and the HTML report can
    /// state the excluded population instead of leaving two different device counts
    /// side by side.
    pub devices_offline: usize,
    /// How many of `devices_total` are online but not something NinjaOne patch
    /// management covers ([`Device::is_patchable`]). Excluded from every fleet-health
    /// rollup alongside the offline devices, and counted separately so the scope
    /// note can name both: `devices_total − devices_offline − devices_unpatchable`
    /// is the compliance denominator. Counted over online devices only so the three
    /// numbers reconcile — an offline switch is in `devices_offline`, not here.
    pub devices_unpatchable: usize,
    /// Which patch families the fleet-health rollups actually cover, taken from the
    /// query's patch-type facet.
    ///
    /// The compliance/severity/age rollups are computed from the *current* patch
    /// feeds, and only the families the query asked for are fetched at all — a
    /// whole-fleet third-party feed is the largest fetch in the app, so an OS-only
    /// query does not page it. That makes "compliant" mean "no pending OS patches"
    /// on such a query, which is a defensible reading but not one the operator can
    /// infer from a bare percentage. Reported so every surface can name its scope.
    pub patch_families: PatchFamilies,
    /// What changed since the previous comparable run — counts plus capped lists,
    /// so it ships whole.
    pub changes: RunChanges,
    pub generated_at: String,
    /// When the underlying whole-fleet patch data was last fetched (see
    /// [`QueryResult::data_fetched_at`]).
    pub data_fetched_at: String,
    pub exploit_data: crate::exploits::ExploitDataStatus,
}

impl QuerySummary {
    /// Builds the IPC summary from the full result, cloning only the first
    /// `first_page` rows and reboot-pending devices (not the whole row/device sets).
    pub fn from_result(result: &QueryResult, first_page: usize) -> Self {
        let reboot = || result.devices.iter().filter(|d| d.needs_reboot);
        Self {
            rows: result.rows.iter().take(first_page).cloned().collect(),
            rows_total: result.rows.len(),
            reboot_devices: reboot().take(first_page).cloned().collect(),
            reboot_devices_total: reboot().count(),
            compliance: result.compliance.clone(),
            compliance_total: result.compliance_total.clone(),
            uncounted_orgs: result.uncounted_orgs.clone(),
            compliance_by_os: result.compliance_by_os.clone(),
            failures: result
                .failures
                .iter()
                .map(|f| f.with_names_capped(FAILURE_NAMES_SUMMARY_CAP))
                .collect(),
            failing_devices: count_failing_devices(&result.rows),
            severity_by_org: result.severity_by_org.clone(),
            age_buckets: result.age_buckets.clone(),
            worst_devices: result.worst_devices.clone(),
            offline_backlog: result.offline_backlog.clone(),
            time_to_install: result.time_to_install.clone(),
            first_seen: result.first_seen.clone(),
            sla_policy: result.sla_policy,
            approvals: result.approvals.capped(STUCK_DEVICES_SUMMARY_CAP),
            devices_total: result.devices_total,
            devices_offline: result.devices_offline,
            devices_unpatchable: result.devices_unpatchable,
            patch_families: result.patch_families,
            changes: result.changes.clone(),
            generated_at: result.generated_at.clone(),
            data_fetched_at: result.data_fetched_at.clone(),
            exploit_data: result.exploit_data.clone(),
        }
    }
}

#[cfg(test)]
impl QueryResult {
    /// A result with nothing in it, for a test that fills in only what it reads:
    /// `QueryResult { rows, ..QueryResult::blank() }`. Typed out field by field so a
    /// new one is a compile error here and nowhere else in the tests. What must show
    /// every field filled is the IPC fixture, not this.
    pub(crate) fn blank() -> Self {
        Self {
            rows: Vec::new(),
            devices: Vec::new(),
            compliance: Vec::new(),
            compliance_total: Default::default(),
            uncounted_orgs: Vec::new(),
            compliance_by_os: Vec::new(),
            failures: Vec::new(),
            severity_by_org: Vec::new(),
            age_buckets: Vec::new(),
            worst_devices: Default::default(),
            offline_backlog: Default::default(),
            time_to_install: Default::default(),
            first_seen: Default::default(),
            sla_policy: Default::default(),
            instance: "https://app.ninjarmm.com".into(),
            approvals: Default::default(),
            devices_total: 0,
            devices_offline: 0,
            devices_unpatchable: 0,
            scope: Default::default(),
            changes: Default::default(),
            sla_aged_from_release: 0,
            generated_at: "2026-01-01 00:00:00 UTC".into(),
            data_fetched_at: "2026-01-01 00:00:00 UTC".into(),
            exploit_data: Default::default(),
            patch_families: PatchFamilies {
                os: true,
                software: true,
            },
        }
    }
}

#[cfg(test)]
mod tests;
