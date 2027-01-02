//! What the Compliance tab's figures mean and what they leave out: adapters that hand
//! the result's own numbers to the sentences in [`crate::shared`], which the backend
//! compiles too, so the in-app wording and the exports' are the same.

use crate::shared;
use crate::shared::CVE_COLUMN_NOTES;
pub(crate) use crate::shared::{
    HeadlineFigure, OFFLINE_BACKLOG_NOTE, PCT_BANDS, REBOOT_COLUMN_NOTES,
    VULNERABILITY_COUNTS_NOTE, WORST_DEVICES_NOTE, format_pct, group_thousands, median,
    nearest_rank, product_display_name, strip_version_token, uncounted_orgs_note,
};
use crate::types::{
    ComplianceBucket, ExploitDataStatus, FirstSeenTracking, PatchFamilies, SlaExempt, SlaPolicy,
};

use super::sla_policy_summary;

/// [`shared::first_seen_sentence`] for a result's record.
pub(crate) fn first_seen_note(t: &FirstSeenTracking) -> Option<String> {
    shared::first_seen_sentence(t.since.as_deref(), t.from_app_record, t.pending_records)
}

/// The "reboot pending" chip's tooltip.
pub(crate) const REBOOT_PENDING_HELP: &str = REBOOT_COLUMN_NOTES[0].1;

/// The reboot-expectation chips' tooltip (Yes, Maybe, No and Likely share one note).
pub(crate) const REBOOT_EXPECTED_HELP: &str = REBOOT_COLUMN_NOTES[1].1;

/// The CVEs header's tooltip.
pub(crate) const CVES_HELP: &str = CVE_COLUMN_NOTES[0].1;

/// The "exploited" chip's and the "Known exploited only" filter's tooltip.
pub(crate) const EXPLOITED_HELP: &str = CVE_COLUMN_NOTES[1].1;

/// The note above the Patches table about the exploit data, or `None` when there is
/// nothing to add: shown while it downloads or cannot be had, and when it is off only
/// if the run asked for "Known exploited only" — which then lists nothing, and must
/// say why. A backend that predates the data sends no state at all.
pub(crate) fn exploit_note(status: &ExploitDataStatus, exploited_only: bool) -> Option<&str> {
    match status.state.as_str() {
        "ready" | "" => None,
        "off" if !exploited_only => None,
        _ => Some(&status.sentence),
    }
}

/// The "exploited" chip's tooltip: which CVEs, when the row knows, then what the
/// mark means.
pub(crate) fn exploited_title(cves: Option<&str>) -> String {
    match cves {
        Some(cves) => format!("{cves}\n\n{EXPLOITED_HELP}"),
        None => EXPLOITED_HELP.to_string(),
    }
}

/// The Compliance tab's four headline figures: [`shared::headline_figures`] for a
/// result's fleet total.
pub(crate) fn compliance_kpis(
    total: &ComplianceBucket,
    devices_offline: usize,
    devices_unpatchable: usize,
) -> [HeadlineFigure; 4] {
    shared::headline_figures(&shared::FleetTotals {
        devices_total: total.devices_total,
        devices_within_sla: total.devices_within_sla,
        within_sla_pct: total.within_sla_pct,
        devices_fully_patched: total.devices_fully_patched,
        fully_patched_pct: total.fully_patched_pct,
        urgent_pending: total.urgent_pending,
        urgent_past_sla: total.urgent_past_sla,
        devices_offline,
        devices_unpatchable,
    })
}

/// [`shared::calculation_notes`] for a result's own policy, patch families and
/// first-seen record.
pub(crate) fn calculation_notes(
    policy: &SlaPolicy,
    families: PatchFamilies,
    first_seen: &FirstSeenTracking,
) -> Vec<(&'static str, String)> {
    let any_no_sla = SlaExempt::BANDS
        .iter()
        .any(|(_, get, _)| get(&policy.exempt));
    shared::calculation_notes(
        &sla_policy_summary(policy),
        any_no_sla,
        families.label(),
        first_seen_note(first_seen),
    )
}

/// [`shared::compliance_scope_note`] for a result's patch families.
pub(crate) fn compliance_scope_note(
    devices_offline: usize,
    devices_unpatchable: usize,
    families: PatchFamilies,
) -> String {
    shared::compliance_scope_note(
        devices_offline,
        devices_unpatchable,
        families.os,
        families.software,
    )
}

/// The CSS class per [`PCT_BANDS`] entry, best first.
pub(crate) const PCT_BAND_CLASSES: [&str; PCT_BANDS.len()] = ["bar-good", "bar-warn", "bar-bad"];

/// The CSS class of the [`PCT_BANDS`] entry a percentage falls in.
pub(crate) fn pct_band_class(pct: f64) -> &'static str {
    PCT_BAND_CLASSES[shared::pct_band(pct)]
}
