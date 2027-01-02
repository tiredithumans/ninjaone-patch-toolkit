//! What a compliance figure means, for this crate's types: thin adapters that hand
//! a result's own numbers to the sentences in [`shared`], which `web-rs` compiles too.
//!
//! `web-rs` has adapters of its own over its mirrored types, so the IPC fixture still
//! carries these functions' output for the fixture's result under `wording`, and the
//! frontend's `the_wording_matches_the_backend` holds its adapters to it.

use crate::settings::{SlaBySeverity, SlaPolicy};

use super::*;

/// [`shared::headline_figures`] for a result's fleet total.
pub fn headline_figures(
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

impl FirstSeenTracking {
    /// [`shared::first_seen_sentence`] for this record.
    pub fn sentence(&self) -> Option<String> {
        shared::first_seen_sentence(
            self.since.as_deref(),
            self.from_app_record,
            self.pending_records,
        )
    }
}

/// [`shared::calculation_notes`] for a result's own policy, patch families and
/// first-seen record.
pub fn calculation_notes(
    policy: &SlaPolicy,
    families: PatchFamilies,
    first_seen: &FirstSeenTracking,
) -> Vec<(&'static str, String)> {
    let any_no_sla = SlaBySeverity::BANDS
        .into_iter()
        .any(|s| policy.exempt.get(s));
    shared::calculation_notes(
        &policy.describe(),
        any_no_sla,
        families.label(),
        first_seen.sentence(),
    )
}
