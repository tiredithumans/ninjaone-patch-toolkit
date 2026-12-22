use std::collections::{BTreeMap, BTreeSet};

use super::super::state::{DeviceSelection, Progress, SelectedPatch};
use super::super::{AppliedFilters, Tab};
use super::*;
use crate::types::{
    ActionKind, ActionRequest, ActionSettings, AuditRecord, AuthStatus, CveExposure, DeviceSummary,
    ExploitDataStatus, FailureGroup, FilterParams, GroupBy, JobReport, JobRequest, JobState,
    KevEntry, Location, Organization, PatchFamilies, PatchGroup, PatchQueryArgs, PatchRow,
    PlannedTarget, RebootChoice, RebootExpected, RebootMode, RowSort, RowSortKey, RunRecord,
};

/// A group header counts the axis it is NOT grouped by. Inverting these still
/// renders a plausible number, so assert the direction explicitly.
#[test]
fn group_header_counts_the_opposite_axis() {
    // Grouped by device: the header says how many patches that device has.
    assert_eq!(group_count_label(true, 1_200, 1), "1,200 patches");
    // Grouped by patch: the header says how many devices need it.
    assert_eq!(group_count_label(false, 1_200, 340), "340 devices");
    assert_eq!(group_count_label(true, 0, 0), "0 patches");
    assert_eq!(group_count_label(false, 0, 0), "0 devices");
}

/// The key explains the glyphs on the page and no others: a legend for symbols that
/// are not there is a line taken from the table for nothing.
#[test]
fn the_flag_key_lists_only_the_flags_on_the_page() {
    let labels = |rows: &[PatchRow], running: i64| {
        flag_key(rows, |id| id == running)
            .into_iter()
            .map(|f| f.label)
            .collect::<Vec<_>>()
    };
    let plain = sel_row(1, "web-01", Some("KB1"), "Update", "OS");
    assert!(labels(&[], 0).is_empty());
    assert!(labels(std::slice::from_ref(&plain), 0).is_empty());

    let mut pending = plain.clone();
    pending.needs_reboot = true;
    let mut required = plain.clone();
    required.reboot_expected = RebootExpected::Yes;
    let mut likely = plain.clone();
    likely.reboot_expected = RebootExpected::Likely;
    // Each once, in the key's own order rather than the rows'.
    assert_eq!(
        labels(&[likely, required.clone(), required, pending, plain], 0),
        ["reboot pending", "reboot required", "reboot likely"]
    );
    let on_a_job = sel_row(7, "web-07", None, "7-Zip", "SOFTWARE");
    assert_eq!(labels(&[on_a_job], 7), ["job running"]);
}

/// The member table's first two columns hold whichever half the group header does not
/// name; a header naming the other half would mislabel every row under it.
#[test]
fn group_member_headers_name_the_half_the_group_does_not() {
    assert_eq!(
        group_member_headers(true),
        ["KB", "Patch", "Severity", "Status"]
    );
    assert_eq!(
        group_member_headers(false),
        ["Device", "Organization", "Severity", "Status"]
    );
}

/// The typed-count gate exists to make a forced reboot hard to fire by accident.
#[test]
fn only_a_forced_reboot_demands_a_typed_confirmation() {
    assert!(needs_typed_confirmation(
        false,
        ActionKind::Reboot,
        Some(RebootMode::Forced)
    ));
    // A normal reboot, and every non-reboot action, confirm with a click.
    assert!(!needs_typed_confirmation(
        false,
        ActionKind::Reboot,
        Some(RebootMode::Normal)
    ));
    assert!(!needs_typed_confirmation(false, ActionKind::Reboot, None));
    assert!(!needs_typed_confirmation(
        false,
        ActionKind::OsPatchApply,
        Some(RebootMode::Forced)
    ));
    // A blocked plan can't be dispatched at all, so demanding a typed count
    // would just be a dead end.
    assert!(!needs_typed_confirmation(
        true,
        ActionKind::Reboot,
        Some(RebootMode::Forced)
    ));
}

/// Only a refusal before anything was sent may land in the dialog, whose way forward
/// is Re-plan: after a partial dispatch, an unreadable reply, or an error once sending
/// had started, that would send again to devices that already acted — and once
/// sending starts the dialog is closed, so nobody would read it there.
#[test]
fn only_a_refusal_before_sending_stays_in_the_confirmation_dialog() {
    let checking = RunPhase::Checking;
    let sending = RunPhase::Sending(SendProgress { done: 1, total: 3 });
    assert_eq!(run_failure(None, checking, false), RunFailure::Refused);
    assert_eq!(
        run_failure(Some("somethingElse"), checking, false),
        RunFailure::Refused
    );
    assert_eq!(run_failure(None, sending, false), RunFailure::MidSend);
    assert_eq!(
        run_failure(None, RunPhase::Sent, false),
        RunFailure::MidSend
    );
    // `clear_session` closed the dialog and reset the phase.
    assert_eq!(
        run_failure(None, RunPhase::Idle, true),
        RunFailure::SessionEnded
    );
    // Either may outrun the start event, so the code decides, not the phase.
    for phase in [checking, sending, RunPhase::Idle] {
        for ended in [false, true] {
            assert_eq!(
                run_failure(Some(crate::types::ERR_PARTIAL_DISPATCH), phase, ended),
                RunFailure::Partial
            );
            assert_eq!(
                run_failure(Some(crate::types::ERR_REPLY_UNREADABLE), phase, ended),
                RunFailure::Unreadable
            );
        }
    }
    // The wire value the backend's `error::ERR_PARTIAL_DISPATCH` sends.
    assert_eq!(crate::types::ERR_PARTIAL_DISPATCH, "partialDispatch");
    // Frontend-only, so it must not collide with a code the backend does send.
    assert_ne!(
        crate::types::ERR_REPLY_UNREADABLE,
        crate::types::ERR_PARTIAL_DISPATCH
    );
}

/// A failure the operator cannot re-plan from says to look before sending again, and
/// keeps the backend's own words.
#[test]
fn a_failure_after_sending_started_says_to_check_before_sending_again() {
    for failure in [
        RunFailure::Unreadable,
        RunFailure::SessionEnded,
        RunFailure::MidSend,
    ] {
        let text = run_failure_message(failure, "boom");
        assert!(text.contains("(boom)"), "{text}");
        assert!(text.contains("Jobs before sending again."), "{text}");
    }
    assert_eq!(run_failure_message(RunFailure::Refused, "boom"), "boom");
    assert_eq!(run_failure_message(RunFailure::Partial, "boom"), "boom");
    assert!(sent_in_ended_session_message(3).contains("sent to 3 devices"));
    assert!(sent_in_ended_session_message(0).contains("Nothing was sent"));
}

/// A save that failed after switching tenants must clear the screen like a
/// successful switch; any other failure changed nothing.
#[test]
fn only_a_tenant_changed_save_error_switches_tenant() {
    assert!(save_switched_tenant(Some(crate::types::ERR_TENANT_CHANGED)));
    assert!(!save_switched_tenant(None));
    assert!(!save_switched_tenant(Some(
        crate::types::ERR_PARTIAL_DISPATCH
    )));
    // The wire value the backend's `error::ERR_TENANT_CHANGED` sends.
    assert_eq!(crate::types::ERR_TENANT_CHANGED, "tenantChanged");
}

#[test]
fn confirm_is_refused_until_the_device_count_is_typed_exactly() {
    // No typed count required: a click is enough.
    assert!(can_confirm_action(false, false, false, false, "", "12"));

    // Typed count required.
    assert!(can_confirm_action(false, false, false, true, "12", "12"));
    assert!(
        can_confirm_action(false, false, false, true, "  12  ", "12"),
        "surrounding whitespace is forgiven"
    );
    assert!(!can_confirm_action(false, false, false, true, "", "12"));
    assert!(!can_confirm_action(false, false, false, true, "1", "12"));
    assert!(!can_confirm_action(false, false, false, true, "13", "12"));
    assert!(
        !can_confirm_action(false, false, false, true, "1 2", "12"),
        "interior whitespace is not stripped"
    );

    // A blocked plan or an in-flight dispatch overrides everything, so a
    // correct count cannot double-fire an action.
    assert!(!can_confirm_action(true, false, false, true, "12", "12"));
    assert!(!can_confirm_action(false, true, false, true, "12", "12"));
    assert!(!can_confirm_action(true, false, false, false, "", "12"));
    assert!(!can_confirm_action(false, true, false, false, "", "12"));

    // A failed dispatch spent the single-use token: Run must stay off until a
    // fresh plan replaces it, however correct the typed count is.
    assert!(!can_confirm_action(false, false, true, false, "", "12"));
    assert!(!can_confirm_action(false, false, true, true, "12", "12"));
}

#[test]
fn page_count_never_reports_zero_pages() {
    assert_eq!(
        page_count(0, 100),
        1,
        "an empty result is still 'Page 1 of 1'"
    );
    assert_eq!(page_count(1, 100), 1);
    assert_eq!(
        page_count(100, 100),
        1,
        "an exact fill must not spill a page"
    );
    assert_eq!(page_count(101, 100), 2);
    assert_eq!(page_count(40_000, 100), 400);
    // Degenerate page size must not divide by zero.
    assert_eq!(page_count(50, 0), 1);
}

/// The stored page index outlives the result it was chosen against, so every
/// read has to clamp. Not clamping is what stranded the view past the end when
/// an auto-refresh returned fewer rows.
#[test]
fn clamp_page_pulls_a_stale_index_back_into_range() {
    assert_eq!(clamp_page(0, 1), 0);
    assert_eq!(clamp_page(7, 400), 7, "in range is left alone");
    assert_eq!(clamp_page(399, 400), 399, "the last page is in range");
    assert_eq!(clamp_page(400, 400), 399, "one past the end clamps back");
    assert_eq!(clamp_page(9_999, 3), 2);
    // A result that shrank to empty still has one page, index 0.
    assert_eq!(clamp_page(12, 1), 0);
    assert_eq!(clamp_page(12, 0), 0, "no pages must not underflow");
}

#[test]
fn the_paged_total_follows_the_view_not_the_row_count() {
    // Grouping only ever collapses rows, so `groups_total <= rows_total` and the
    // row-derived bound is always the looser of the two. Clamping a grouped page
    // against it is what let a silent refresh ask for a group page past the end.
    assert_eq!(paged_total(false, 40_000, 400), 40_000, "flat pages rows");
    assert_eq!(paged_total(true, 40_000, 400), 400, "grouped pages headers");

    // The bug this pins: 40,000 rows is 400 pages, 400 groups is 4. A stored index
    // of 7 is in range for the row bound and three pages past the end for the group
    // bound — the grouped table renders nothing while the pager reads "Page 8 of 400".
    let stale = 7;
    assert_eq!(
        clamp_page(stale, page_count(paged_total(true, 40_000, 400), 100)),
        3,
        "the grouped bound pulls the stale index back to the last real page"
    );
    assert_eq!(
        clamp_page(stale, page_count(paged_total(false, 40_000, 400), 100)),
        stale,
        "the same index is legitimately in range for the flat view"
    );

    // An empty result of either shape still has one page, index 0.
    assert_eq!(paged_total(true, 0, 0), 0);
    assert_eq!(clamp_page(9, page_count(paged_total(true, 0, 0), 100)), 0);
}

#[test]
fn page_bounds_clamp_to_the_total() {
    assert_eq!(page_bounds(0, 100, 250), (0, 100));
    assert_eq!(page_bounds(1, 100, 250), (100, 200));
    // Last page is partial.
    assert_eq!(page_bounds(2, 100, 250), (200, 250));
    // Exact fill: the last page is full, not empty.
    assert_eq!(page_bounds(1, 100, 200), (100, 200));
    // Past the end yields an empty, non-panicking range.
    assert_eq!(page_bounds(9, 100, 250), (250, 250));
    assert_eq!(page_bounds(0, 100, 0), (0, 0));
}

#[test]
fn pager_summary_is_one_based_and_names_its_unit() {
    assert_eq!(
        pager_summary("Rows", 0, 100, 12_300),
        "Rows 1\u{2013}100 of 12,300 \u{00b7} Page 1 of 123"
    );
    assert_eq!(
        pager_summary("Groups", 1, 100, 250),
        "Groups 101\u{2013}200 of 250 \u{00b7} Page 2 of 3"
    );
    // The last page reports the real end, not the page size.
    assert_eq!(
        pager_summary("Rows", 2, 100, 250),
        "Rows 201\u{2013}250 of 250 \u{00b7} Page 3 of 3"
    );
    // An empty result must not read "1–0 of 0".
    assert_eq!(
        pager_summary("Devices", 0, 100, 0),
        "Devices 0\u{2013}0 of 0 \u{00b7} Page 1 of 1"
    );
}

#[test]
fn page_steps_saturate_at_both_ends() {
    assert_eq!(prev_page(0), 0, "Prev on the first page stays put");
    assert_eq!(prev_page(5), 4);
    assert_eq!(next_page(0, 3), 1);
    assert_eq!(next_page(2, 3), 2, "Next on the last page stays put");
    // A stale index past the end still lands on the last page, not beyond it.
    assert_eq!(next_page(99, 3), 2);
    assert_eq!(next_page(0, 1), 0, "a single page has nowhere to go");
    assert_eq!(next_page(0, 0), 0, "no pages must not underflow");
}

#[test]
fn group_thousands_inserts_separators() {
    assert_eq!(group_thousands(0), "0");
    assert_eq!(group_thousands(42), "42");
    assert_eq!(group_thousands(1_000), "1,000");
    assert_eq!(group_thousands(12_300), "12,300");
    assert_eq!(group_thousands(1_234_567), "1,234,567");
}

#[test]
fn non_empty_collapses_blank_to_none() {
    assert_eq!(non_empty("   ".to_string()), None);
    assert_eq!(non_empty(" hi ".to_string()), Some("hi".to_string()));
}

#[test]
fn next_sort_cycles_none_asc_desc_none() {
    let key = RowSortKey::Device;
    let asc = next_sort(None, key);
    assert_eq!(asc, Some(RowSort { key, desc: false }));
    let desc = next_sort(asc, key);
    assert_eq!(desc, Some(RowSort { key, desc: true }));
    assert_eq!(next_sort(desc, key), None);
    // A different key restarts ascending.
    assert_eq!(
        next_sort(desc, RowSortKey::Kb),
        Some(RowSort {
            key: RowSortKey::Kb,
            desc: false
        })
    );
}

#[test]
fn aria_sort_and_glyph_follow_the_active_key() {
    let key = RowSortKey::Severity;
    assert_eq!(aria_sort(None, key), "none");
    let asc = Some(RowSort { key, desc: false });
    assert_eq!(aria_sort(asc, key), "ascending");
    assert_eq!(aria_sort(asc, RowSortKey::Kb), "none");
    assert_eq!(sort_glyph(asc, key), " ▲");
    assert_eq!(sort_glyph(Some(RowSort { key, desc: true }), key), " ▼");
    assert_eq!(sort_glyph(asc, RowSortKey::Kb), "");
}

fn sortable(device: &str, sev: &str, installed: Option<&str>) -> PatchRow {
    PatchRow {
        device_id: 1,
        device_name: device.into(),
        organization: "Org".into(),
        location: None,
        device_role: None,
        os_name: None,
        offline: false,
        needs_reboot: false,
        reboot_expected: RebootExpected::None,
        patch_type: "OS".into(),
        kb: None,
        name: "Patch".into(),
        severity: sev.into(),
        status: "PENDING".into(),
        first_seen_date: None,
        installed_date: installed.map(Into::into),
        product_identifier: None,
        cve_count: None,
        exploited_cves: None,
    }
}

fn sel_row(device_id: i64, device: &str, kb: Option<&str>, name: &str, ty: &str) -> PatchRow {
    PatchRow {
        device_id,
        device_name: device.into(),
        organization: "Org".into(),
        location: None,
        device_role: None,
        os_name: None,
        offline: false,
        needs_reboot: false,
        reboot_expected: RebootExpected::None,
        patch_type: ty.into(),
        kb: kb.map(Into::into),
        name: name.into(),
        severity: "Critical".into(),
        status: "PENDING".into(),
        first_seen_date: None,
        installed_date: None,
        product_identifier: None,
        cve_count: None,
        exploited_cves: None,
    }
}

/// A Shift-click takes every row between it and the row clicked before it, in
/// either direction, both ends included — and is an ordinary click when that row is
/// not on this page (no earlier click, or one made on a page since left).
#[test]
fn a_shift_click_takes_the_rows_between_the_two_clicks() {
    assert_eq!(shift_click_range(Some(1), Some(4)), Some(1..=4));
    assert_eq!(shift_click_range(Some(4), Some(1)), Some(1..=4));
    assert_eq!(shift_click_range(Some(2), Some(2)), Some(2..=2));
    assert_eq!(shift_click_range(None, Some(3)), None);
    assert_eq!(shift_click_range(Some(3), None), None);

    // The anchor is found by the identity the selection keys a row by, so the
    // same KB on another device is not it, and a row from another page is nowhere.
    let page = [
        sel_row(1, "web-01", Some("KB1"), "Update one", "OS"),
        sel_row(2, "web-02", Some("KB1"), "Update one", "OS"),
        sel_row(2, "web-02", None, "Chrome 138", "SOFTWARE"),
    ];
    let key = |r: &PatchRow| patch_key(r);
    assert_eq!(row_position(&page, 2, &key(&page[1])), Some(1));
    assert_eq!(row_position(&page, 2, &key(&page[2])), Some(2));
    assert_eq!(row_position(&page, 9, &key(&page[0])), None);

    // The range goes through the same selection surgery as any tick: the rows in
    // it, each on its own device, and nothing outside it.
    let mut sel = BTreeMap::new();
    let range = shift_click_range(Some(0), Some(1)).expect("both on the page");
    apply_rows_selection(&mut sel, &page[range], true);
    assert_eq!(sel.len(), 2);
    assert_eq!(
        sel[&2].patches.len(),
        1,
        "the third row was not in the range"
    );
}

/// The idle action bar names what a selection can reach from its tab: a device
/// ticked on Needs Reboot cannot be patched or sent a script.
#[test]
fn the_idle_action_bar_promises_only_what_its_tab_can_reach() {
    let rows = action_bar_hint(SelectionSource::PatchRows, false).expect("a hint");
    let devices = action_bar_hint(SelectionSource::Devices, false).expect("a hint");
    assert!(rows.contains("patch") && rows.contains("script"));
    assert!(!devices.contains("patch") && !devices.contains("script"));
    for kind in ActionKind::ALL {
        if !device_selection_allows(kind) {
            assert!(
                source_disabled_reason(SelectionSource::Devices, kind).is_some(),
                "{kind:?} is not offered from a device selection"
            );
        }
    }
    // With every action blocked (the web demo, a read-only sign-in) the bar says why
    // instead of asking for a selection nothing can use.
    for source in [SelectionSource::PatchRows, SelectionSource::Devices] {
        assert_eq!(action_bar_hint(source, true), None);
    }
}

/// The guard chain's *order* is load-bearing and was only reachable by reading
/// `run_query_inner`: a demo run must be decided before the auth guard (the demo
/// has no session and would otherwise be told to sign in), and the busy guard
/// before both (an auto-refresh tick during a manual Run must not start a second).
#[test]
fn run_decision_orders_its_guards() {
    use RunDecision::*;

    // An in-flight run wins over everything, including demo. A silent tick skips...
    assert_eq!(
        run_decision(true, false, true, true, true, false),
        AlreadyRunning
    );
    assert_eq!(
        run_decision(false, true, true, true, true, false),
        AlreadyRunning
    );
    // ...but a manual Run or drill-down is queued, never silently dropped. The Run
    // button stays enabled during an auto-refresh, so dropping it made a click do
    // nothing while the table went on showing the previous scope.
    assert_eq!(run_decision(false, true, false, false, true, false), Queue);
    assert_eq!(run_decision(true, false, false, false, true, false), Queue);

    // Demo beats the auth and status guards — it needs neither.
    assert_eq!(run_decision(false, false, false, true, false, true), Demo);

    assert_eq!(
        run_decision(false, false, false, false, false, false),
        NotSignedIn
    );
    assert_eq!(
        run_decision(false, false, false, false, true, true),
        NoStatusSelected
    );
    assert_eq!(run_decision(false, false, true, false, true, false), Run);
}

/// Several clicks during one in-flight run collapse into one re-run, and a queued
/// refresh keeps its `force` no matter what is queued after it.
#[test]
fn queued_runs_collapse_and_keep_force() {
    assert_eq!(queue_run(None, false), Some(false));
    assert_eq!(queue_run(None, true), Some(true));
    assert_eq!(queue_run(Some(true), false), Some(true), "force is sticky");
    assert_eq!(queue_run(Some(false), true), Some(true));
}

/// The slot drains only once nothing is in flight — the run still going is what
/// fires it — and draining empties it so it fires once.
#[test]
fn queued_run_fires_once_after_the_run_in_flight_settles() {
    let mut slot = Some(true);
    assert_eq!(take_queued_run(&mut slot, true, false), None);
    assert_eq!(take_queued_run(&mut slot, false, true), None);
    assert_eq!(slot, Some(true), "still queued while a run is in flight");
    assert_eq!(take_queued_run(&mut slot, false, false), Some(true));
    assert_eq!(slot, None);
    assert_eq!(take_queued_run(&mut slot, false, false), None, "fires once");
}

#[test]
fn progress_stages_land_on_their_own_counters() {
    let mut p = Progress::default();
    apply_progress_stage(&mut p, "devices", 10, None);
    apply_progress_stage(&mut p, "osPatches", 20, Some(40));
    apply_progress_stage(&mut p, "swPatches", 30, None);
    apply_progress_stage(&mut p, "osInstalls", 40, None);
    apply_progress_stage(&mut p, "swInstalls", 50, None);
    assert_eq!(progress_records(&p), 150);
    assert!(!p.joining);
    apply_progress_stage(&mut p, "somethingNew", 999, Some(1));
    assert_eq!(progress_records(&p), 150, "an unknown stage is ignored");
    apply_progress_stage(&mut p, "joining", 0, None);
    assert!(p.joining);
}

/// Only the feeds that have reported are listed, in a fixed order, each with its
/// size when NinjaOne announced one — so a feed the query never asked for is not
/// shown sitting at zero, and the inventory (which announces nothing) is a count.
#[test]
fn the_loading_panel_lists_the_feeds_that_have_reported() {
    let mut p = Progress::default();
    assert!(progress_lines(&p).is_empty(), "nothing has answered yet");

    apply_progress_stage(&mut p, "swPatches", 120_000, Some(563_255));
    apply_progress_stage(&mut p, "devices", 4_210, None);
    let lines = progress_lines(&p);
    assert_eq!(
        lines
            .iter()
            .map(|l| (l.label, l.count.as_str()))
            .collect::<Vec<_>>(),
        [
            ("Devices", "4,210"),
            ("Third-party patches", "120,000 of 563,255"),
        ]
    );
    assert_eq!(lines[0].fraction, None);
    let fraction = lines[1].fraction.expect("a sized feed has a fraction");
    assert!((fraction - 120_000.0 / 563_255.0).abs() < 1e-9);

    // An empty feed is done, not 0 of 0 forever.
    apply_progress_stage(&mut p, "osPatches", 0, Some(0));
    assert_eq!(progress_lines(&p)[1].fraction, Some(1.0));
}

/// The bar is measured against the sizes NinjaOne announced when any feed has one,
/// and only otherwise guessed from the previous run — which is what it always was,
/// wrong whenever the scope differed and absent on a session's first run.
#[test]
fn the_progress_bar_is_measured_when_a_feed_announced_its_size() {
    let mut p = Progress::default();
    assert_eq!(progress_fraction(&p, 5_000.0, None), None, "indeterminate");
    assert_eq!(
        progress_fraction(&p, 5_000.0, Some(20_000.0)),
        Some(0.25),
        "no size yet: the previous run's duration"
    );
    assert_eq!(progress_fraction(&p, 5_000.0, Some(0.0)), None);

    // The inventory announces nothing, so it does not make the bar measurable.
    apply_progress_stage(&mut p, "devices", 9_000, None);
    assert_eq!(progress_fraction(&p, 5_000.0, Some(20_000.0)), Some(0.25));

    apply_progress_stage(&mut p, "osPatches", 5_000, Some(10_000));
    apply_progress_stage(&mut p, "swPatches", 10_000, Some(90_000));
    assert_eq!(
        progress_fraction(&p, 19_000.0, Some(20_000.0)),
        Some(0.15),
        "15,000 of 100,000 records, whatever the clock says"
    );

    // Held under 1: the rollups still follow the last record.
    apply_progress_stage(&mut p, "osPatches", 10_000, Some(10_000));
    apply_progress_stage(&mut p, "swPatches", 90_000, Some(90_000));
    assert_eq!(progress_fraction(&p, 0.0, None), Some(0.95));
    // A feed that ran past its announced size cannot push the bar past the rest.
    apply_progress_stage(&mut p, "swPatches", 500_000, Some(90_000));
    assert_eq!(progress_fraction(&p, 0.0, None), Some(0.95));
}

/// Only equality is ever asked of the stamp, so wrapping is safe — and a plain
/// `+ 1` would panic in debug at the boundary.
#[test]
fn query_seq_wraps_and_compares_by_equality() {
    assert_eq!(next_query_seq(0), 1);
    assert_eq!(next_query_seq(u64::MAX), 0, "wraps rather than panicking");

    assert!(!is_superseded(7, 7), "my own run is not superseded");
    assert!(is_superseded(8, 7), "a newer run supersedes mine");
    // Across the wrap the comparison still behaves.
    let mine = u64::MAX;
    assert!(is_superseded(next_query_seq(mine), mine));
}

/// A lookup, script-library or job-list reply asked for before a sign-out,
/// sign-in, re-authorization or tenant switch must not repaint after it: the
/// previous tenant's organization ids would then scope the new tenant's query.
#[test]
fn a_reply_from_an_ended_session_is_dropped() {
    let epoch = 3;
    assert!(!outlived_session(epoch, epoch), "same session: applied");
    // `clear_session` moves the epoch with the same wrapping step as a run.
    assert!(outlived_session(next_query_seq(epoch), epoch));
    assert!(outlived_session(next_query_seq(u64::MAX), u64::MAX));
}

/// A manual run is a new scope and a silent refresh the same scope with fresher
/// data; `run_plan` is where that difference is decided, and this pins it.
#[test]
fn a_manual_run_resets_the_view_and_a_silent_one_keeps_it() {
    let sort = RowSort {
        key: RowSortKey::Organization,
        desc: true,
    };
    let base = RunContext {
        silent: false,
        same_query: false,
        grouped: false,
        rows_total: 450,
        groups_total: 0,
        page_size: 100,
        current_page: 3,
        current_sort: Some(sort),
        sort_on_next_run: None,
    };
    let manual = run_plan(base);
    assert_eq!(manual.page, 0);
    assert_eq!(
        manual.sort, None,
        "canonical order unless a view link queued one"
    );
    assert!(!manual.keep_selection && !manual.reopen_groups);
    assert_eq!(manual.fetch, ViewFetch::SeedFirstPage);

    let linked = run_plan(RunContext {
        sort_on_next_run: Some(sort),
        ..base
    });
    assert_eq!(linked.sort, Some(sort));
    assert_eq!(
        linked.fetch,
        ViewFetch::Rows(0),
        "a sorted page 0 is fetched, not seeded"
    );
    let silent = run_plan(RunContext {
        silent: true,
        ..base
    });
    assert_eq!(silent.page, 3);
    assert_eq!(
        silent.sort,
        Some(sort),
        "the operator's sort survives a refresh"
    );
    assert!(silent.keep_selection);
    assert_eq!(silent.fetch, ViewFetch::Rows(3));

    // A manual ↻ Refresh of the query on screen lands like a manual run, but the
    // selection is pruned rather than dropped.
    let refreshed = run_plan(RunContext {
        same_query: true,
        ..base
    });
    assert_eq!(refreshed.page, 0);
    assert!(refreshed.keep_selection && !refreshed.reopen_groups);

    // The result shrank under the refresh: the page is clamped to the last one.
    let shrunk = run_plan(RunContext {
        silent: true,
        rows_total: 150,
        ..base
    });
    assert_eq!(shrunk.page, 1);
}

/// A grouped view fetches headers whatever the sort, and only a silent refresh of
/// a grouped view reopens the operator's groups.
#[test]
fn a_grouped_run_fetches_headers_and_a_silent_one_reopens_groups() {
    let base = RunContext {
        silent: false,
        same_query: false,
        grouped: true,
        rows_total: 10_000,
        groups_total: 250,
        page_size: 100,
        current_page: 2,
        current_sort: Some(RowSort {
            key: RowSortKey::Organization,
            desc: false,
        }),
        sort_on_next_run: None,
    };
    let manual = run_plan(base);
    assert_eq!(manual.fetch, ViewFetch::Groups(0));
    assert!(!manual.reopen_groups);

    let silent = run_plan(RunContext {
        silent: true,
        ..base
    });
    assert_eq!(silent.fetch, ViewFetch::Groups(2));
    assert!(silent.reopen_groups);
    // Fewer groups now: clamped against the group total, not the row total.
    let shrunk = run_plan(RunContext {
        silent: true,
        groups_total: 120,
        ..base
    });
    assert_eq!(
        shrunk.fetch,
        ViewFetch::Groups(1),
        "paged by groups, not rows"
    );
}

/// Only a run of the query already on screen counts as the same query; with no
/// query on screen there is nothing a selection was made against.
#[test]
fn same_query_needs_a_query_on_screen_and_no_change() {
    let args = query(&["PENDING", "FAILED"]);
    assert!(!same_query(None, &args));
    let mut reordered = args.clone();
    reordered.statuses.reverse();
    assert!(
        same_query(Some(&args), &reordered),
        "tick order is no change"
    );
    let mut other = args.clone();
    other.patch_type = "OS".into();
    assert!(!same_query(Some(&args), &other));
}

/// Only the groups still listed on the new header page stay open, and only those
/// holding the previous result's members are refetched, in header order.
#[test]
fn only_groups_still_listed_stay_open() {
    let group = |key: &str| PatchGroup {
        key: key.into(),
        label: String::new(),
        sublabel: None,
        rows: 0,
        devices: 0,
        severity: String::new(),
        severity_rank: 0,
        device_id: None,
        offline: false,
        needs_reboot: false,
        reboot_expected: RebootExpected::None,
        exploited: false,
    };
    let set = |keys: &[&str]| -> BTreeSet<String> { keys.iter().map(|k| k.to_string()).collect() };
    let groups = [group("b"), group("a"), group("c")];
    // Open when the refresh landed: a, c and one that left the result.
    let stale = set(&["a", "c", "gone"]);
    let settled = settle_open_groups(&stale, &stale, &groups);
    assert_eq!(settled.open, set(&["a", "c"]));
    assert_eq!(
        settled.refetch,
        vec!["a".to_string(), "c".to_string()],
        "in header order"
    );
    assert_eq!(
        settle_open_groups(&BTreeSet::new(), &BTreeSet::new(), &groups),
        OpenGroups {
            open: BTreeSet::new(),
            refetch: Vec::new()
        }
    );
    // While the headers loaded the operator closed "c" and opened "b", whose
    // members came from the new result: "c" stays closed, "b" is not refetched.
    let settled = settle_open_groups(&stale, &set(&["a", "b"]), &groups);
    assert_eq!(settled.open, set(&["a", "b"]));
    assert_eq!(settled.refetch, vec!["a".to_string()]);
}

/// The load-bearing half of the selection model. Ticking one row must affect
/// only that row: an earlier shape swept every KB on the device into the
/// selection, which made the one path capable of per-patch targeting unable to
/// receive a subset.
#[test]
fn ticking_one_row_does_not_tick_the_devices_other_rows() {
    let mut sel = BTreeMap::new();
    let a = sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS");
    let b = sel_row(1, "web-01", Some("KB2"), "Security Update", "OS");

    apply_row_selection(&mut sel, &a, true);

    assert_eq!(sel.len(), 1, "the device entered the selection");
    let device = sel.get(&1).expect("device present");
    assert_eq!(device.patches.len(), 1, "only the ticked row");
    assert!(!device.patches.contains_key(&patch_key(&b)));
}

/// The batched form is the row-by-row form applied in order: a slice that mixes
/// two devices and an orphan lands exactly what ticking each row would, and
/// unticking the same slice empties the map again.
#[test]
fn applying_a_slice_matches_applying_each_row() {
    let rows = [
        sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS"),
        sel_row(1, "web-01", Some("KB2"), "Security Update", "OS"),
        sel_row(2, "web-02", None, "7-Zip", "SOFTWARE"),
        sel_row(ORPHAN_DEVICE_ID, "", Some("KB9"), "Orphan", "OS"),
    ];

    let mut batched = BTreeMap::new();
    apply_rows_selection(&mut batched, &rows, true);
    let mut one_by_one = BTreeMap::new();
    for row in &rows {
        apply_row_selection(&mut one_by_one, row, true);
    }
    assert_eq!(batched.len(), 2, "two devices, no orphan");
    assert_eq!(
        batched.keys().collect::<Vec<_>>(),
        one_by_one.keys().collect::<Vec<_>>()
    );
    for (id, device) in &batched {
        assert_eq!(
            device.patches.keys().collect::<Vec<_>>(),
            one_by_one[id].patches.keys().collect::<Vec<_>>(),
            "device {id}"
        );
    }

    apply_rows_selection(&mut batched, &rows, false);
    assert!(batched.is_empty(), "unticking the slice empties the map");
}

/// A patch row with no device id is never a dispatch target.
#[test]
fn an_orphan_row_cannot_enter_the_selection() {
    let mut sel = BTreeMap::new();
    let orphan = sel_row(ORPHAN_DEVICE_ID, "", Some("KB1"), "Cumulative Update", "OS");
    apply_row_selection(&mut sel, &orphan, true);
    assert!(sel.is_empty());
}

/// A device enters with its first ticked row and leaves with its last, so a
/// device with nothing ticked is never dispatched against.
#[test]
fn a_device_leaves_the_selection_with_its_last_row() {
    let mut sel = BTreeMap::new();
    let a = sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS");
    let b = sel_row(1, "web-01", Some("KB2"), "Security Update", "OS");

    apply_row_selection(&mut sel, &a, true);
    apply_row_selection(&mut sel, &b, true);
    assert_eq!(sel[&1].patches.len(), 2);

    apply_row_selection(&mut sel, &a, false);
    assert_eq!(sel[&1].patches.len(), 1, "device stays while a row remains");

    apply_row_selection(&mut sel, &b, false);
    assert!(
        sel.is_empty(),
        "the device leaves with its last row, so it is never dispatched empty"
    );
}

/// The two families are targeted differently — OS by KB, software by product
/// title — so a row has to remember which it is. Keying only by KB made software
/// rows indistinguishable from OS rows that happen to lack one.
#[test]
fn selection_records_the_patch_family_and_drops_an_empty_kb() {
    let mut sel = BTreeMap::new();
    let os = sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS");
    let sw = sel_row(1, "web-01", None, "Google Chrome 138", "SOFTWARE");
    let blank_kb = sel_row(2, "web-02", Some(""), "Firefox 130", "SOFTWARE");

    apply_row_selection(&mut sel, &os, true);
    apply_row_selection(&mut sel, &sw, true);
    apply_row_selection(&mut sel, &blank_kb, true);

    let d1 = &sel[&1].patches;
    assert_eq!(d1.len(), 2, "both families coexist on one device");
    assert!(d1[&patch_key(&os)].is_os);
    assert_eq!(d1[&patch_key(&os)].kb.as_deref(), Some("KB1"));
    assert!(!d1[&patch_key(&sw)].is_os);
    assert_eq!(d1[&patch_key(&sw)].kb, None, "software carries no KB");

    assert_eq!(
        sel[&2].patches[&patch_key(&blank_kb)].kb,
        None,
        "an empty KB string is not a KB"
    );
}

/// Unticking a row on a device that was never selected must not panic or create
/// an entry.
#[test]
fn unticking_an_unselected_row_is_a_no_op() {
    let mut sel = BTreeMap::new();
    let a = sel_row(9, "ghost", Some("KB1"), "Update", "OS");
    apply_row_selection(&mut sel, &a, false);
    assert!(sel.is_empty());
}

/// The header checkbox state counts ticked *rows*: a device with one of its two
/// rows ticked reads indeterminate, and nothing to tick reads unticked.
#[test]
fn rows_selection_state_covers_all_some_none_and_empty() {
    let a = sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS");
    let b = sel_row(1, "web-01", Some("KB2"), "Security Update", "OS");
    let rows = vec![a.clone(), b.clone()];
    let mut sel = BTreeMap::new();

    assert_eq!(
        rows_selection_state(Some(rows.as_slice()), &sel),
        (false, false),
        "none"
    );
    apply_row_selection(&mut sel, &a, true);
    assert_eq!(
        rows_selection_state(Some(rows.as_slice()), &sel),
        (false, true),
        "some"
    );
    apply_row_selection(&mut sel, &b, true);
    assert_eq!(
        rows_selection_state(Some(rows.as_slice()), &sel),
        (true, false),
        "all"
    );

    assert_eq!(
        rows_selection_state(Some::<&[PatchRow]>(&[]), &sel),
        (false, false),
        "empty"
    );
    assert_eq!(
        rows_selection_state::<PatchRow>(None, &sel),
        (false, false),
        "not loaded"
    );
    // The page holds its rows behind `Arc`s; the count must not care.
    let shared: Vec<_> = rows.into_iter().map(std::sync::Arc::new).collect();
    assert_eq!(
        rows_selection_state(Some(shared.as_slice()), &sel),
        (true, false)
    );
}

/// An orphan row cannot be ticked, so it must not hold the header box at
/// indeterminate: a page or group holding one reads fully checked once every
/// selectable row is, and an orphan-only set has nothing to tick.
#[test]
fn an_orphan_row_does_not_hold_the_header_box_partial() {
    let real = sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS");
    let orphan = sel_row(ORPHAN_DEVICE_ID, "", Some("KB9"), "Orphan", "OS");
    assert!(row_selectable(&real) && !row_selectable(&orphan));

    let rows = vec![real, orphan.clone()];
    let mut sel = BTreeMap::new();
    apply_rows_selection(&mut sel, &rows, true);
    assert_eq!(
        rows_selection_state(Some(rows.as_slice()), &sel),
        (true, false),
        "every selectable row is ticked"
    );
    assert_eq!(
        rows_selection_state(Some(std::slice::from_ref(&orphan)), &sel),
        (false, false),
        "nothing to tick"
    );
}

/// A member slot that is missing or failed still needs a load: treating a failure as
/// final left the group's header checkbox dead until the next result.
#[test]
fn a_missing_or_failed_member_slot_still_needs_a_fetch() {
    assert!(needs_member_fetch(None));
    let failed = MemberLoad::from_reply(Err("timed out".to_string()));
    assert!(needs_member_fetch(Some(&failed)));
    let row = sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS");
    let ready = MemberLoad::from_reply(Ok(vec![row]));
    assert!(!needs_member_fetch(Some(&ready)));
}

/// A group is listed because it has rows, so an empty answer (the backend dropped
/// the result: `get_patch_group_members` answers `[]` on a cache miss) is a failure
/// that says so, never an empty group under a header still counting its patches.
#[test]
fn a_group_load_with_no_rows_is_a_failure_not_an_empty_group() {
    let missed = MemberLoad::from_reply(Ok(Vec::new()));
    assert!(missed.rows().is_none());
    assert!(matches!(&missed, MemberLoad::Failed(e) if e.contains("Run the query again")));
    let failed = MemberLoad::from_reply(Err("timed out".to_string()));
    assert!(matches!(&failed, MemberLoad::Failed(e) if e == "timed out"));
}

/// Clearing the secret saves what is already saved: every other field of the payload
/// equals the saved settings, so an unsaved edit in the form cannot ride along.
#[test]
fn clearing_the_secret_sends_the_saved_settings_and_nothing_else() {
    let saved = backend_fixture()["commands"]["get_settings"].clone();
    let args = clear_secret_args(serde_json::from_value(saved.clone()).expect("settings"));
    let mut sent = serde_json::to_value(args).expect("args");
    let sent = sent.as_object_mut().expect("an object");
    assert_eq!(sent.remove("clearSecret"), Some(true.into()));
    assert_eq!(sent.remove("clientSecret"), Some(serde_json::Value::Null));
    for (field, value) in sent {
        assert_eq!(*value, saved[field.as_str()], "{field}");
    }
}

/// The empty Patches table names every filter the run was made with, the ones the
/// old fixed advice left out included.
#[test]
fn an_empty_result_names_the_filters_it_was_run_with() {
    let applied = AppliedFilters {
        statuses: vec!["PENDING".to_string()],
        search: Some("KB999".to_string()),
        exploited_only: true,
        ..Default::default()
    };
    let note = no_match_note(Some(&applied));
    for part in ["Status: Pending", "Search: KB999", "Known exploited only"] {
        assert!(note.contains(part), "{note}");
    }
    assert!(!note.contains("Severity"), "{note}");
    assert_eq!(no_match_note(None), "No patches matched.");
}

#[test]
fn the_scope_bar_names_the_lists_that_did_not_load() {
    let failed = |lists: &[(&'static str, &str)]| {
        let lists: Vec<(&str, String)> = lists
            .iter()
            .map(|(what, why)| (*what, why.to_string()))
            .collect();
        lookups_failed_note(&lists)
    };
    assert_eq!(failed(&[]), None);
    assert_eq!(
        failed(&[("roles", "timed out")]),
        Some(("Couldn't load roles.".into(), "timed out".into()))
    );
    assert_eq!(
        failed(&[
            ("organizations", "timed out"),
            ("roles", "timed out"),
            ("locations", "503"),
        ]),
        Some((
            "Couldn't load organizations, roles and locations.".into(),
            "timed out\n503".into()
        ))
    );
}

/// `save_args` reads the form, unsaved edits and all, so only Save may call it. The
/// payload test above holds what "Clear stored secret" sends; this holds that it is
/// what the button sends.
#[test]
fn only_save_sends_the_settings_form() {
    let src = include_str!("../settings.rs");
    let calls = src.matches("save_args(").count() - src.matches("fn save_args(").count();
    assert_eq!(calls, 1, "Save is the one caller of save_args");
    assert!(src.contains("util::clear_secret_args("));
}

/// A toast sits above an open dialog, so View jobs has to close Settings as well: the
/// tab alone would change unseen behind it, and the click has dismissed the message.
#[test]
fn view_jobs_on_a_toast_closes_settings() {
    assert!(include_str!("../toaster.rs").contains("state.ui.view_jobs()"));
    let (_, rest) = include_str!("../state.rs")
        .split_once("fn view_jobs(self) {")
        .expect("UiState::view_jobs");
    let (body, _) = rest.split_once('}').expect("its end");
    assert!(body.contains("show_settings.set(false)"));
    assert!(body.contains("active_tab.set(Tab::Jobs)"));
}

/// The banner stops asking for a run once there is a result under it, and always
/// says the data is not real.
#[test]
fn the_demo_banner_drops_the_step_already_done() {
    assert!(demo_banner(false).contains("Run query"));
    assert!(!demo_banner(true).contains("Run query"));
    for has_result in [false, true] {
        assert!(demo_banner(has_result).contains("not a live fleet"));
    }
}

/// The prune reads only what the backend answered: a device it does not mention
/// (a cache miss answers nothing) keeps its ticks, and one out of scope loses them.
#[test]
fn a_device_the_answer_does_not_mention_keeps_its_selection() {
    use crate::types::SelectionStatus;
    let a = sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS");
    let b = sel_row(1, "web-01", Some("KB2"), "Security Update", "OS");
    let c = sel_row(2, "web-02", None, "7-Zip", "SOFTWARE");
    let mut sel = BTreeMap::new();
    apply_rows_selection(&mut sel, &[a, b, c], true);

    let probes = selection_probes(&sel);
    assert_eq!(
        prune_selection_from_status(&mut sel, &probes, &[]),
        0,
        "a miss prunes nothing"
    );
    assert_eq!(sel.len(), 2);

    let gone = SelectionStatus {
        device_id: 2,
        in_scope: false,
        offline: false,
        needs_reboot: false,
        present: vec![],
    };
    assert_eq!(prune_selection_from_status(&mut sel, &probes, &[gone]), 1);
    assert!(!sel.contains_key(&2), "out of scope drops the device");
    assert_eq!(sel[&1].patches.len(), 2, "device 1 was not mentioned");
}

/// The probes carry each device's ticked keys, and none for a device-level pick.
#[test]
fn the_probes_name_every_selected_device_and_its_ticks() {
    let a = sel_row(1, "web-01", Some("KB1"), "Cumulative Update", "OS");
    let mut sel = BTreeMap::new();
    apply_row_selection(&mut sel, &a, true);
    apply_device_selection(&mut sel, &reboot_device(5, "db-01", false), true);
    let probes = selection_probes(&sel);
    assert_eq!(probes.len(), 2);
    assert_eq!(probes[0].device_id, 1);
    assert_eq!(probes[0].keys, vec![patch_key(&a)]);
    assert_eq!(probes[1].device_id, 5);
    assert!(probes[1].keys.is_empty());
}

/// The backend computes the same selection key the frontend ticks by: the fixture's
/// `selection_status` answer names device 1's row by exactly `patch_key` of it.
#[test]
fn the_backend_selection_key_is_patch_key() {
    use crate::types::SelectionStatus;
    let fixture = backend_fixture();
    let rows: Vec<PatchRow> =
        serde_json::from_value(fixture["commands"]["query_patches"]["rows"].clone()).expect("rows");
    let status: Vec<SelectionStatus> =
        serde_json::from_value(fixture["commands"]["selection_status"].clone()).expect("status");
    let row = rows
        .iter()
        .find(|r| r.device_id == 1)
        .expect("device 1 row");
    assert_eq!(status[0].device_id, 1);
    assert_eq!(status[0].present, vec![patch_key(row)]);
}

/// An open group's body re-renders only when its own slot changes: same `Arc` is
/// unchanged however the rest of the map moved, a fresh `Arc` (even with equal
/// rows) or a slot appearing/disappearing is a change.
#[test]
fn member_entry_changes_only_by_pointer_or_presence() {
    use std::sync::Arc;
    let a = Some(Arc::new(vec![1]));
    let a_again = a.clone();
    let b = Some(Arc::new(vec![1]));
    assert!(!member_entry_changed(Some(&a), Some(&a_again)));
    assert!(member_entry_changed(Some(&a), Some(&b)));
    assert!(!member_entry_changed::<i32>(Some(&None), Some(&None)));
    assert!(member_entry_changed(Some(&None), Some(&a)));
    assert!(member_entry_changed(Some(&a), Some(&None)));
    assert!(member_entry_changed(None, Some(&a)), "first evaluation");
}

/// `days_from_civil` normalises rather than fails, so 2026-02-31 silently became
/// a day in March and reached the query as a bound the operator never chose.
#[test]
fn impossible_civil_dates_are_rejected() {
    assert_eq!(date_to_epoch("2026-02-31"), None, "February has no 31st");
    assert_eq!(date_to_epoch("2026-04-31"), None, "April has no 31st");
    assert_eq!(date_to_epoch("2026-02-29"), None, "2026 is not a leap year");
    assert_eq!(date_to_epoch("2026-13-01"), None, "no thirteenth month");
    assert_eq!(date_to_epoch("2026-00-10"), None, "no zeroth month");

    // Real dates still parse, including the leap-year cases the rule must not
    // over-reject.
    assert!(date_to_epoch("2026-02-28").is_some());
    assert!(date_to_epoch("2024-02-29").is_some(), "2024 is a leap year");
    assert!(
        date_to_epoch("2000-02-29").is_some(),
        "400-divisible is leap"
    );
    assert_eq!(date_to_epoch("1900-02-29"), None, "100-divisible is not");
    assert!(date_to_epoch("2026-12-31").is_some());
}

/// A date that parses must round-trip, or a bound the operator set comes back as
/// a different day in the control.
#[test]
fn valid_dates_round_trip_through_the_epoch() {
    for d in ["2026-01-01", "2024-02-29", "2026-06-15", "2026-12-31"] {
        assert_eq!(epoch_to_date(date_to_epoch(d)), d, "round trip for {d}");
    }
}

#[test]
fn sev_ordinal_inverts_the_backend_rank_for_every_band() {
    // The backend's `Severity::rank()` is Critical 7, Important 6, Security 5,
    // Moderate 4, Recommended 3, Low 2, Optional 1, Unknown 0. This ordinal must
    // be its exact inverse. Security and Recommended were absent and tied with
    // Unknown below Optional, so a demo sort put ungraded security updates last.
    let ordered = [
        "Critical",
        "Important",
        "Security",
        "Moderate",
        "Recommended",
        "Low",
        "Optional",
        "Unknown",
    ];
    let ordinals: Vec<u8> = ordered.iter().map(|s| sev_ordinal(s)).collect();
    assert_eq!(
        ordinals,
        (0..8).collect::<Vec<u8>>(),
        "every band needs a distinct ordinal in backend rank order"
    );
    assert!(
        sev_ordinal("Security") < sev_ordinal("Optional"),
        "Security must outrank Optional"
    );
    assert!(
        sev_ordinal("Recommended") < sev_ordinal("Unknown"),
        "Recommended must outrank Unknown"
    );
}

#[test]
fn severity_raw_round_trips_every_chart_band() {
    // The severity chart labels bands with display names; the filter holds raw API
    // values. Every band the chart can draw must map to something the filter
    // accepts, or its drill-down silently filters to nothing.
    for (raw, display) in super::super::SEVERITY_OPTIONS {
        assert_eq!(
            severity_raw(display),
            Some(raw),
            "band {display} must map back to {raw}"
        );
    }
    assert_eq!(severity_raw("Nonexistent"), None);
}

/// Severity styling lives in three independent CSS rule families plus the
/// custom-property palette they read, and CSS cannot produce a compile error
/// for a missing rule. This is the substitute: the stylesheet is compiled in
/// and every band is checked for all four definitions.
///
/// It exists because each omission has already shipped. `.chart .seg-*` sets
/// `fill` and is scoped to `.chart`, so it does nothing for a legend `<span>` —
/// Security and Recommended had bar fills but no `.chart-swatch` rule and
/// painted transparent holes next to their counts. Separately,
/// `.sev-optional`/`.sev-unknown` were missing and both collapsed into
/// `.sev-none`, rendering "low priority" and "unmapped" identically.
fn inputs(window: &str, after: &str, before: &str) -> FilterInputs {
    FilterInputs {
        detected_window: window.into(),
        detected_after: after.into(),
        detected_before: before.into(),
        ..Default::default()
    }
}

/// The three date outputs are mutually exclusive — a relative window and an
/// explicit range must never both reach the backend, which would narrow the
/// query twice over.
#[test]
fn a_relative_window_sets_days_and_clears_the_explicit_range() {
    for days in ["1", "7", "30", "90"] {
        let f = filter_params(inputs(days, "2026-01-01", "2026-02-01"));
        assert_eq!(f.detected_within_days, days.parse::<i64>().ok());
        assert_eq!(
            (f.detected_after, f.detected_before),
            (None, None),
            "a relative window must not also send the custom dates that are still \
             sitting in the (hidden) date fields"
        );
    }
}

#[test]
fn a_custom_window_sends_the_range_and_no_day_count() {
    let f = filter_params(inputs("custom", "2026-01-01", "2026-01-31"));
    assert_eq!(f.detected_within_days, None);
    assert_eq!(f.detected_after, Some(1_767_225_600));
    // The whole "before" day is included: midnight + 86_399.
    assert_eq!(f.detected_before, Some(1_769_903_999));
}

/// An unrecognized window must clear every date bound rather than fall through
/// to whatever the custom fields happen to hold — otherwise clearing the
/// dropdown silently keeps filtering.
#[test]
fn an_empty_or_unknown_window_clears_every_date_bound() {
    for window in ["", "nonsense", "365"] {
        let f = filter_params(inputs(window, "2026-01-01", "2026-02-01"));
        assert_eq!(
            (f.detected_within_days, f.detected_after, f.detected_before),
            (None, None, None),
            "window {window:?} must not filter by date at all"
        );
    }
}

/// A half-filled custom range is legitimate ("everything since March"), so one
/// blank bound must not discard the other.
#[test]
fn a_custom_window_tolerates_one_open_end() {
    let f = filter_params(inputs("custom", "2026-03-01", ""));
    assert!(f.detected_after.is_some());
    assert_eq!(f.detected_before, None);

    let f = filter_params(inputs("custom", "", "2026-03-01"));
    assert_eq!(f.detected_after, None);
    assert!(f.detected_before.is_some());
}

fn install_inputs(custom: bool, after: &str, before: &str) -> FilterInputs {
    FilterInputs {
        install_custom: custom,
        install_after: after.into(),
        install_before: before.into(),
        ..Default::default()
    }
}

/// A custom install range reaches the backend as two absolute bounds, the "to"
/// day included whole; in "Last N days" mode nothing is sent even though the
/// hidden date inputs still hold the last range, or they would keep overriding the
/// relative window backend-side.
#[test]
fn a_custom_install_range_is_sent_only_in_custom_mode() {
    let f = filter_params(install_inputs(true, "2026-01-01", "2026-01-31"));
    assert_eq!(f.installed_after, Some(1_767_225_600));
    assert_eq!(f.installed_before, Some(1_769_903_999));

    let open = filter_params(install_inputs(true, "2026-01-01", ""));
    assert_eq!(
        (open.installed_after, open.installed_before),
        (Some(1_767_225_600), None)
    );

    let relative = filter_params(install_inputs(false, "2026-01-01", "2026-01-31"));
    assert_eq!(
        (relative.installed_after, relative.installed_before),
        (None, None)
    );
}

/// The chip says which control was in force, and a custom range with no dates —
/// which sends nothing, so the backend uses the lookback — says the lookback.
#[test]
fn the_install_chip_names_the_range_or_the_lookback() {
    assert_eq!(
        install_window_label(false, 30, "2026-01-01", ""),
        "last 30d"
    );
    assert_eq!(
        install_window_label(true, 30, "2026-03-01", "2026-03-31"),
        "2026-03-01 \u{2192} 2026-03-31"
    );
    assert_eq!(
        install_window_label(true, 30, "2026-03-01", ""),
        "since 2026-03-01"
    );
    assert_eq!(
        install_window_label(true, 30, "", "2026-03-31"),
        "until 2026-03-31"
    );
    assert_eq!(install_window_label(true, 14, " ", ""), "last 14d");
}

/// The inline hint flags exactly the shapes the backend refuses on input alone.
#[test]
fn the_install_range_hint_flags_what_the_backend_would_refuse() {
    assert_eq!(install_range_problem("", ""), None);
    assert_eq!(install_range_problem("2026-03-01", ""), None);
    assert_eq!(install_range_problem("2026-03-01", "2026-03-01"), None);
    assert!(install_range_problem("", "2026-03-31").is_some());
    assert!(install_range_problem("2026-03-31", "2026-03-01").is_some());
}

/// Restoring a preset inverts `filter_params`: the saved end-of-day bound floors
/// back to the day the operator picked, and no range means the relative control.
#[test]
fn install_window_fields_invert_the_saved_range() {
    let f = filter_params(install_inputs(true, "2026-03-01", "2026-03-31"));
    assert_eq!(
        install_window_fields(f.installed_after, f.installed_before),
        (true, "2026-03-01".to_string(), "2026-03-31".to_string())
    );
    assert_eq!(
        install_window_fields(None, None),
        (false, String::new(), String::new())
    );
}

#[test]
fn identity_and_text_facets_pass_through_with_blanks_dropped() {
    let f = filter_params(FilterInputs {
        organization_ids: vec![7, 11],
        location_ids: vec![8],
        role_ids: vec![9],
        device_group_ids: vec![12],
        node_classes: vec!["WINDOWS_SERVER".into()],
        severities: vec!["CRITICAL".into()],
        os_name: "  Windows 11  ".into(),
        search: "   ".into(),
        ..Default::default()
    });
    assert_eq!(f.organization_ids, vec![7, 11]);
    assert_eq!(f.location_ids, vec![8]);
    assert_eq!(f.role_ids, vec![9]);
    assert_eq!(f.device_group_ids, vec![12]);
    assert_eq!(f.node_classes, vec!["WINDOWS_SERVER".to_string()]);
    assert_eq!(f.severities, vec!["CRITICAL".to_string()]);
    // Trimmed, and a whitespace-only box is "no filter" rather than a search
    // for spaces that would match nothing.
    assert_eq!(f.os_name_contains.as_deref(), Some("Windows 11"));
    assert_eq!(f.search, None);
}

#[test]
fn dates_round_trip_through_epoch_including_leap_days() {
    for date in [
        "1970-01-01",
        "2000-02-29",
        "2024-02-29",
        "2026-12-31",
        "2100-03-01",
    ] {
        let epoch = date_to_epoch(date).expect("parses");
        assert_eq!(epoch_to_date(Some(epoch)), date, "round trip for {date}");
    }
    assert_eq!(epoch_to_date(None), "");
    assert_eq!(date_to_epoch(""), None);
    assert_eq!(date_to_epoch("2026-13-01"), None);
    assert_eq!(date_to_epoch("2026-01-32"), None);
    assert_eq!(date_to_epoch("2026-01-01-01"), None);
}

/// `<input type="number">` treats `min`/`max` as advisory — a user can type or
/// paste anything — so the clamp is the real guard, and a value that does not
/// parse must leave the field as it was rather than resetting it to a bound.
#[test]
fn settings_numbers_clamp_and_keep_the_old_value_on_garbage() {
    assert_eq!(parse_clamped("8080", 11434u16, 1024, 65535), 8080);
    assert_eq!(
        parse_clamped("80", 11434u16, 1024, 65535),
        1024,
        "below min"
    );
    assert_eq!(parse_clamped("99999", 11434u16, 1024, 65535), 65535);
    assert_eq!(
        parse_clamped("abc", 11434u16, 1024, 65535),
        11434,
        "unparseable input must not silently rewrite the field"
    );
    assert_eq!(parse_clamped("", 30i64, 1, 3650), 30);
    assert_eq!(parse_clamped("  45  ", 30i64, 1, 3650), 45);
    assert_eq!(parse_clamped("0", 8usize, 1, 16), 1);
}

/// Clearing the box is how an operator un-sets a remediation script, so blank
/// must reach `None`; a typo must not, or the action would be offered against
/// an id that can only 404 at dispatch.
#[test]
fn an_optional_script_id_clears_on_blank_and_holds_on_garbage() {
    assert_eq!(parse_optional_id("123", None), Some(123));
    assert_eq!(parse_optional_id("", Some(123)), None);
    assert_eq!(parse_optional_id("   ", Some(123)), None);
    assert_eq!(parse_optional_id("abc", Some(123)), Some(123));
    assert_eq!(parse_optional_id("0", Some(123)), Some(123));
    assert_eq!(parse_optional_id("-4", Some(123)), Some(123));
}

/// Precedence, not just presence: telling a signed-out operator to "select a
/// device" sends them to fix the wrong thing.
#[test]
fn the_disabled_reason_names_the_most_fundamental_obstacle_first() {
    let blocked = Some("Sign in to run patch actions.".to_string());
    let rows = SelectionSource::PatchRows;
    assert_eq!(
        action_disabled_reason(blocked.clone(), rows, 0, true).as_deref(),
        Some("Sign in to run patch actions."),
        "auth outranks both selection and dispatch state"
    );
    assert_eq!(
        action_disabled_reason(None, rows, 0, true).as_deref(),
        Some("Select at least one patch row first"),
        "an empty selection outranks an in-flight dispatch"
    );
    // The Needs Reboot tab selects devices, so it asks for one.
    assert_eq!(
        action_disabled_reason(None, SelectionSource::Devices, 0, false).as_deref(),
        Some("Select at least one device first")
    );
    assert_eq!(
        action_disabled_reason(None, rows, 3, true).as_deref(),
        Some("Wait for the current plan or dispatch to finish")
    );
    assert_eq!(action_disabled_reason(None, rows, 3, false), None);
}

#[test]
fn the_selection_summary_counts_and_mentions_offline_only_when_present() {
    assert_eq!(selection_summary(0, 0, 0), None);
    assert_eq!(
        selection_summary(2, 5, 0).as_deref(),
        Some("2 devices selected · 5 patch rows"),
        "a zero offline count must not clutter every selection"
    );
    assert_eq!(
        selection_summary(2, 5, 1).as_deref(),
        Some("2 devices selected · 5 patch rows · 1 offline")
    );
    // An action against an offline device is queued rather than run, so the
    // counts stay legible at fleet scale.
    assert_eq!(
        selection_summary(1200, 34500, 7).as_deref(),
        Some("1,200 devices selected · 34,500 patch rows · 7 offline")
    );
}

#[test]
fn severity_css_defines_every_band() {
    const CSS: &str = include_str!("../../../styles.css");

    for (raw, display) in super::super::SEVERITY_OPTIONS {
        let slug = raw.to_ascii_lowercase();
        for required in [
            format!("--sev-{slug}:"),
            format!("--sev-{slug}-fg:"),
            format!(".sev-{slug} {{"),
            format!(".chart .seg-{slug} {{"),
            format!(".chart-swatch.seg-{slug} {{"),
        ] {
            assert!(
                CSS.contains(&required),
                "severity band {display} ({raw}) is missing `{required}` in styles.css"
            );
        }
    }
}

/// The pinned cells carry a z-index and `.toasts` has none, so without a stacking
/// context of its own the table was drawn over a toast, its × button included.
#[test]
fn a_table_keeps_its_pinned_cells_under_the_toasts() {
    let css = include_str!("../../../styles.css");
    let body = css
        .split_once("\n.table-wrap {")
        .and_then(|(_, rest)| rest.split_once("\n}"))
        .map(|(body, _)| body)
        .expect("a .table-wrap rule");
    assert!(body.contains("isolation: isolate;"), "{body}");
}

/// The palette is the single source of the eight band colors; the three rule
/// families must read it rather than re-stating hex values, which is what let
/// the bar fill and the legend swatch drift apart in the first place.
#[test]
fn severity_rules_read_the_palette_instead_of_restating_colors() {
    const CSS: &str = include_str!("../../../styles.css");

    for (raw, _) in super::super::SEVERITY_OPTIONS {
        let slug = raw.to_ascii_lowercase();
        for (rule, expected) in [
            (
                format!(".chart .seg-{slug} {{"),
                format!("var(--sev-{slug})"),
            ),
            (
                format!(".chart-swatch.seg-{slug} {{"),
                format!("var(--sev-{slug})"),
            ),
        ] {
            let body = CSS
                .split_once(&rule)
                .and_then(|(_, rest)| rest.split_once('}'))
                .map(|(body, _)| body)
                .unwrap_or_else(|| panic!("no rule body for `{rule}`"));
            assert!(
                body.contains(&expected),
                "`{rule}` should use {expected} rather than its own copy of the color"
            );
        }
    }
}

#[test]
fn sev_class_distinguishes_optional_from_unknown() {
    // Both used to collapse into `sev-none`, rendering "low priority" and
    // "NinjaOne sent a value we couldn't map" identically.
    assert_eq!(sev_class("Optional"), "sev sev-optional");
    assert_eq!(sev_class("Unknown"), "sev sev-unknown");
    assert_eq!(sev_class("Security"), "sev sev-security");
    assert_eq!(sev_class("Recommended"), "sev sev-recommended");
    assert_eq!(sev_class("something-else"), "sev sev-none");
}

#[test]
fn sort_patch_rows_matches_backend_semantics() {
    // Severity ascending surfaces the most urgent first.
    let mut rows = vec![
        sortable("low", "Low", None),
        sortable("crit", "Critical", None),
        sortable("mod", "Moderate", None),
    ];
    sort_patch_rows(
        &mut rows,
        RowSort {
            key: RowSortKey::Severity,
            desc: false,
        },
    );
    let names: Vec<_> = rows.iter().map(|r| r.device_name.as_str()).collect();
    assert_eq!(names, ["crit", "mod", "low"]);

    // Missing dates sort last even on a descending sort.
    let mut rows = vec![
        sortable("a", "Low", Some("2026-01-05")),
        sortable("b", "Low", None),
        sortable("c", "Low", Some("2026-03-01")),
    ];
    sort_patch_rows(
        &mut rows,
        RowSort {
            key: RowSortKey::InstalledDate,
            desc: true,
        },
    );
    let names: Vec<_> = rows.iter().map(|r| r.device_name.as_str()).collect();
    assert_eq!(names, ["c", "a", "b"]);
}

#[test]
fn aged_badge_flags_only_nonzero_backlogs() {
    assert_eq!(aged_badge(0), ("", "0".to_string(), ""));
    assert_eq!(
        aged_badge(3),
        (
            "sev-critical",
            "⚠ 3".to_string(),
            "Past SLA — needs attention"
        )
    );
}

#[test]
fn severity_and_status_classes_map_known_and_unknown_values() {
    assert_eq!(sev_class("Critical"), "sev sev-critical");
    assert_eq!(sev_class("nonsense"), "sev sev-none");
    assert_eq!(status_class("PENDING"), "stat stat-pending");
    assert_eq!(status_class("FAILED"), "stat stat-failed");
    assert_eq!(status_class("???"), "stat");
}

#[test]
fn tab_class_marks_only_the_active_tab() {
    assert_eq!(tab_class(Tab::Patches, Tab::Patches), "tab tab-on");
    assert_eq!(tab_class(Tab::Patches, Tab::Reboot), "tab");
}

#[test]
fn summary_line_is_tab_aware() {
    let c = SummaryCounts {
        rows_total: 12_300,
        devices_total: 540,
        failures: 7,
        failing_devices: 5,
        orgs: 3,
        devices_counted: 512,
        reboot: 12,
    };
    assert_eq!(
        summary_line(Tab::Patches, &c),
        "12,300 patch rows across 540 devices"
    );
    assert_eq!(
        summary_line(Tab::Failures, &c),
        // Against the devices that actually failed, not the fleet.
        "7 failing patches on 5 devices"
    );
    assert_eq!(
        summary_line(Tab::Compliance, &c),
        "3 organizations \u{00b7} 512 of 540 devices counted"
    );
    // Jobs shows dispatch history, not query output, so the query's counts would
    // be actively misleading there.
    assert_eq!(summary_line(Tab::Jobs, &c), "Dispatched actions");
    assert_eq!(
        summary_line(Tab::Reboot, &c),
        "12 of 540 devices need reboot"
    );

    // One of anything reads as one: "1 organizations" was on screen.
    let one = SummaryCounts {
        rows_total: 1,
        devices_total: 1,
        failures: 1,
        failing_devices: 1,
        orgs: 1,
        devices_counted: 1,
        reboot: 1,
    };
    assert_eq!(
        summary_line(Tab::Patches, &one),
        "1 patch row across 1 device"
    );
    assert_eq!(
        summary_line(Tab::Failures, &one),
        "1 failing patch on 1 device"
    );
    assert_eq!(
        summary_line(Tab::Compliance, &one),
        "1 organization \u{00b7} 1 of 1 device counted"
    );
    assert_eq!(
        summary_line(Tab::Reboot, &one),
        "1 of 1 device needs reboot"
    );
}

#[test]
fn a_sparkline_maps_values_into_a_unit_box_with_y_inverted() {
    // Two points, ascending: first at the bottom (y=1), last at the top (y=0).
    let p = sparkline_points(&[0.0, 10.0]);
    assert_eq!(p, vec![(0.0, 1.0), (1.0, 0.0)]);

    // A flat series has no range to divide by; draw it down the middle rather than
    // producing NaN and an empty path.
    let flat = sparkline_points(&[5.0, 5.0, 5.0]);
    assert_eq!(flat, vec![(0.0, 0.5), (0.5, 0.5), (1.0, 0.5)]);

    assert!(sparkline_points(&[]).is_empty());
    assert_eq!(sparkline_points(&[7.0]), vec![(0.5, 0.5)]);
}

/// History accumulates every completed query, and they did not all measure the same
/// thing. Charting an OS-only run beside an ALL run would read as the backlog
/// halving overnight when all that changed was the Type chip.
#[test]
fn a_trend_line_only_carries_runs_that_measured_the_same_thing() {
    let base = RunRecord {
        instance: "https://app.ninjarmm.com".into(),
        os_patches: true,
        software_patches: true,
        scoped: false,
        rows_total: 100,
        ..RunRecord::default()
    };
    let os_only = RunRecord {
        software_patches: false,
        rows_total: 40,
        ..base.clone()
    };
    let filtered = RunRecord {
        scoped: true,
        rows_total: 10,
        ..base.clone()
    };
    let other_tenant = RunRecord {
        instance: "https://eu.ninjarmm.com".into(),
        ..base.clone()
    };
    // Same flags, different facets (another org): not the same series.
    let other_scope = RunRecord {
        scope_key: "org=2".into(),
        rows_total: 55,
        ..base.clone()
    };
    let newest = RunRecord {
        rows_total: 90,
        ..base.clone()
    };

    // The newest record defines the series.
    let history = vec![
        os_only,
        other_tenant,
        other_scope,
        base.clone(),
        filtered,
        newest.clone(),
    ];
    let series = trend_series(&history, 60);
    assert_eq!(
        series.len(),
        2,
        "only the two comparable whole-fleet ALL runs"
    );
    assert_eq!(series[0].rows_total, 100);
    assert_eq!(series[1].rows_total, 90, "newest last");

    assert!(trend_series(&[], 60).is_empty());
}

/// The limit keeps the most recent runs, not the first ones.
#[test]
fn a_long_history_keeps_its_newest_runs() {
    let runs: Vec<RunRecord> = (0..10)
        .map(|i| RunRecord {
            rows_total: i,
            ..RunRecord::default()
        })
        .collect();
    let series = trend_series(&runs, 3);
    assert_eq!(
        series.iter().map(|r| r.rows_total).collect::<Vec<_>>(),
        vec![7, 8, 9]
    );
}

fn job(kind: ActionKind, dry_run: bool) -> JobReport {
    JobReport {
        id: 1,
        batch_id: 1,
        device_id: 7,
        device_name: "srv-1".into(),
        organization: "Contoso".into(),
        kind,
        detail: "Apply OS patches".into(),
        dry_run,
        state: JobState::Running,
        dispatched_at: "2026-06-28 10:00:00 UTC".into(),
        duration_seconds: None,
        activity_id: None,
        series_uid: None,
        exit_code: None,
        request: None,
    }
}

#[test]
fn job_mode_label_distinguishes_dispatch_kinds() {
    assert_eq!(job_mode_label(&job(ActionKind::OsPatchScan, false)), "Live");
    assert_eq!(
        job_mode_label(&job(ActionKind::Reboot, false)),
        "Live + reboot"
    );
    // NinjaOne's own policy decides whether a native apply restarts.
    assert_eq!(
        job_mode_label(&job(ActionKind::OsPatchApply, false)),
        "Live (may reboot)"
    );
    // A script restarts only when it was told to: rebootBehavior is on the request.
    let mut never = job(ActionKind::OsPatchRemediate, false);
    never.request = Some(JobRequest::default());
    assert_eq!(job_mode_label(&never), "Live");
    let mut auto = never.clone();
    auto.request = Some(JobRequest {
        reboot: RebootChoice::Auto,
        ..JobRequest::default()
    });
    assert_eq!(job_mode_label(&auto), "Live + restart if pending");
    // A preview applies — and reboots — nothing, so it wins over the reboot
    // indication rather than reading "Live + reboot" for a run that does neither.
    assert_eq!(job_mode_label(&job(ActionKind::Reboot, true)), "Dry run");
}

#[test]
fn a_job_row_names_the_patches_it_was_sent() {
    let mut j = job(ActionKind::SoftwarePatchRemediate, false);
    assert_eq!(job_targets_summary(&j), None, "no recorded request");
    j.request = Some(JobRequest::default());
    assert_eq!(job_targets_summary(&j), None, "an empty list is no list");

    j.request = Some(JobRequest {
        targets: vec!["7-Zip 24.08".into(), "Zoom 6.2".into()],
        ..JobRequest::default()
    });
    let (short, full) = job_targets_summary(&j).unwrap();
    assert_eq!(short, "7-Zip 24.08, Zoom 6.2");
    assert_eq!(full, short);

    j.request = Some(JobRequest {
        targets: ["KB1", "KB2", "KB3", "KB4", "KB5"]
            .map(String::from)
            .to_vec(),
        ..JobRequest::default()
    });
    let (short, full) = job_targets_summary(&j).unwrap();
    assert_eq!(short, "KB1, KB2, KB3, and 2 more");
    assert_eq!(full, "KB1, KB2, KB3, KB4, KB5");
}

/// The reference scripts' codes, and only for the kinds that run them.
#[test]
fn remediation_exit_codes_are_explained_only_for_remediation_jobs() {
    for (code, short) in [
        (0, "done"),
        (1, "bad input"),
        (2, "nothing matched"),
        (3, "incomplete"),
        (4, "restart held back"),
        (5, "environment error"),
        (10, "no install mechanism"),
    ] {
        assert_eq!(
            remediation_exit_meaning(ActionKind::OsPatchRemediate, code).map(|m| m.0),
            Some(short),
            "{code}"
        );
    }
    assert_eq!(
        remediation_exit_meaning(ActionKind::OsPatchRemediate, 7),
        None
    );
    // A hand-picked script defines its own codes.
    assert_eq!(remediation_exit_meaning(ActionKind::Script, 4), None);
}

#[test]
fn format_duration_is_blank_while_running() {
    assert_eq!(format_duration(None), "");
    assert_eq!(format_duration(Some(0)), "0s");
    assert_eq!(format_duration(Some(45)), "45s");
    assert_eq!(format_duration(Some(60)), "1m 0s");
    assert_eq!(format_duration(Some(3_725)), "62m 5s");
}

#[test]
fn correlator_names_where_to_find_the_run_in_ninjaone() {
    // With no script-output endpoint in v2, this tooltip is how an operator
    // gets from a job row to the run in the NinjaOne console.
    let mut j = job(ActionKind::Script, false);
    assert_eq!(j.correlator(), "");

    j.series_uid = Some("uid-9".into());
    assert_eq!(j.correlator(), "NinjaOne job uid-9");

    // A numeric activity id is more precise, so it wins.
    j.activity_id = Some(4242);
    assert_eq!(j.correlator(), "NinjaOne activity 4242");
}

#[test]
fn detected_label_humanizes_each_window() {
    assert_eq!(
        detected_label("1", "", ""),
        Some("last 24 hours".to_string())
    );
    assert_eq!(detected_label("7", "", ""), Some("last 7 days".to_string()));
    assert_eq!(
        detected_label("30", "", ""),
        Some("last 30 days".to_string())
    );
    assert_eq!(
        detected_label("90", "", ""),
        Some("last 90 days".to_string())
    );
    assert_eq!(detected_label("", "", ""), None);
    assert_eq!(
        detected_label("custom", "2026-01-01", "2026-02-01"),
        Some("2026-01-01 \u{2192} 2026-02-01".to_string())
    );
    assert_eq!(
        detected_label("custom", "2026-01-01", ""),
        Some("after 2026-01-01".to_string())
    );
    assert_eq!(
        detected_label("custom", "", "2026-02-01"),
        Some("before 2026-02-01".to_string())
    );
    assert_eq!(detected_label("custom", "", ""), None);
}

#[test]
fn parse_inline_splits_bold_runs() {
    assert_eq!(parse_inline("plain"), vec![MdSpan::Text("plain".into())]);
    assert_eq!(
        parse_inline("**Lead.** then text"),
        vec![
            MdSpan::Strong("Lead.".into()),
            MdSpan::Text(" then text".into()),
        ]
    );
    assert_eq!(
        parse_inline("a **b** c **d**"),
        vec![
            MdSpan::Text("a ".into()),
            MdSpan::Strong("b".into()),
            MdSpan::Text(" c ".into()),
            MdSpan::Strong("d".into()),
        ]
    );
    // An unterminated marker stays literal so no content is dropped.
    assert_eq!(
        parse_inline("trailing **oops"),
        vec![MdSpan::Text("trailing **oops".into())]
    );
}

#[test]
fn parse_changelog_handles_headings_lists_and_wrapped_bullets() {
    let src = "### Added\n\n- **Compliance by OS.** A per-OS\n  bar chart and table.\n- Second item.\n\n### Fixed\n\n- A fix.";
    assert_eq!(
        parse_changelog(src),
        vec![
            MdBlock::Heading("Added".into()),
            MdBlock::List(vec![
                vec![
                    MdSpan::Strong("Compliance by OS.".into()),
                    // The wrapped continuation line folds into the bullet.
                    MdSpan::Text(" A per-OS bar chart and table.".into()),
                ],
                vec![MdSpan::Text("Second item.".into())],
            ]),
            MdBlock::Heading("Fixed".into()),
            MdBlock::List(vec![vec![MdSpan::Text("A fix.".into())]]),
        ]
    );
}

#[test]
fn parse_changelog_treats_plain_text_as_a_paragraph() {
    // The GitHub fallback note has no markdown markers.
    assert_eq!(
        parse_changelog("See the release notes on GitHub for what's new in v1.2.3."),
        vec![MdBlock::Paragraph(vec![MdSpan::Text(
            "See the release notes on GitHub for what's new in v1.2.3.".into()
        )])]
    );
    assert!(parse_changelog("   \n\n  ").is_empty());
}

fn org(id: i64, name: &str) -> Organization {
    Organization {
        id,
        name: name.to_string(),
    }
}

fn loc(id: i64, name: &str, org_id: i64) -> Location {
    Location {
        id,
        name: name.to_string(),
        organization_id: Some(org_id),
    }
}

fn ids(locs: &[Location]) -> Vec<i64> {
    locs.iter().map(|l| l.id).collect()
}

/// The backend's `list_locations` rule, applied client-side: no organization
/// selected offers every location (an org-less one included); a selection offers
/// only its organizations' locations, and an org-less one is never among them.
#[test]
fn locations_follow_the_org_scope_like_the_backend_filter() {
    let orphan = Location {
        id: 99,
        name: "Unassigned".into(),
        organization_id: None,
    };
    let all = vec![
        loc(10, "HQ", 1),
        loc(20, "Depot", 2),
        loc(11, "Lab", 1),
        orphan,
    ];
    assert_eq!(ids(&locations_for(&all, &[])), vec![10, 20, 11, 99]);
    assert_eq!(ids(&locations_for(&all, &[1])), vec![10, 11]);
    assert_eq!(ids(&locations_for(&all, &[2, 1])), vec![10, 20, 11]);
    assert!(
        locations_for(&all, &[7]).is_empty(),
        "an org with no locations"
    );
}

/// The demo's picker and the signed-in one must offer the same list for the
/// same scope, now that the signed-in one derives it from the full list.
#[test]
fn locations_for_matches_the_demo_sample_for_every_scope() {
    let all = crate::demo::sample_locations(&[]);
    for orgs in [
        vec![],
        vec![1],
        vec![2],
        vec![1, 2],
        vec![1, 2, 3],
        vec![999],
    ] {
        assert_eq!(
            ids(&locations_for(&all, &orgs)),
            ids(&crate::demo::sample_locations(&orgs)),
            "orgs {orgs:?}"
        );
    }
}

/// Narrowing the org scope prunes the location selection in the same call, so a
/// drill-down that runs right after reads a selection with no other org's site
/// left in it — the async reload let `drill_run` read the stale one, and the
/// drilled query came back empty.
#[test]
fn narrowing_the_org_scope_prunes_the_location_selection_at_once() {
    let all = vec![loc(10, "HQ", 1), loc(20, "Depot", 2), loc(11, "Lab", 1)];
    let (offered, selected) = scope_locations(Some(&all), &[2], vec![10, 20]);
    assert_eq!(ids(&offered), vec![20]);
    assert_eq!(selected, vec![20], "org 1's HQ is dropped");

    // Back to every organization: everything is offered, nothing is dropped.
    let (offered, selected) = scope_locations(Some(&all), &[], vec![10, 20]);
    assert_eq!(ids(&offered), vec![10, 20, 11]);
    assert_eq!(selected, vec![10, 20]);

    // A preset restored before the list arrived keeps its ids; pruning against a
    // list that is not there would drop all of them. The list's arrival prunes.
    let (offered, selected) = scope_locations(None, &[1], vec![10, 20]);
    assert!(offered.is_empty());
    assert_eq!(selected, vec![10, 20]);
    let (_, selected) = scope_locations(Some(&all), &[1], selected);
    assert_eq!(selected, vec![10]);

    // A tenant with no locations at all is a loaded, empty list: prune to nothing.
    let (_, selected) = scope_locations(Some(&[]), &[], vec![10]);
    assert!(selected.is_empty());
}

/// Selected ids resolve in the lookup's order, and an id with no lookup row is
/// dropped rather than rendered as a bare number.
#[test]
fn names_for_resolves_in_lookup_order_and_names_unknown_ids() {
    let orgs = vec![org(1, "Acme"), org(2, "Globex"), org(3, "Initech")];
    // An id the lookup cannot resolve is still in the query, so it is still on
    // the chip — dropping it read as "whole fleet" beside a result it narrowed
    // to nothing.
    assert_eq!(
        names_for(&[3, 1, 99], orgs.clone().into_iter()),
        vec![
            "Acme".to_string(),
            "Initech".to_string(),
            "#99 (not found)".to_string()
        ]
    );
    assert!(names_for(&[], orgs.into_iter()).is_empty());
}

#[test]
fn the_picker_search_matches_case_insensitively() {
    let orgs = vec![org(1, "Acme Corp"), org(2, "Globex"), org(3, "acme labs")];
    let hits: Vec<String> = matching_options(&orgs, " ACME ")
        .into_iter()
        .map(|o| o.name)
        .collect();
    assert_eq!(hits, vec!["Acme Corp".to_string(), "acme labs".to_string()]);
    // An empty needle is "no filter", not "match nothing".
    assert_eq!(matching_options(&orgs, "").len(), 3);
    assert!(matching_options(&orgs, "zzz").is_empty());
}

/// The collapsed summary names a short selection and counts a long one.
#[test]
fn the_selection_summary_names_a_short_selection_and_counts_a_long_one() {
    assert_eq!(
        selection_label(&[], "All organizations"),
        "All organizations"
    );
    assert_eq!(selection_label(&["Acme".into()], "All"), "Acme");
    assert_eq!(
        selection_label(&["Acme".into(), "Globex".into()], "All"),
        "Acme, Globex"
    );
    assert_eq!(
        selection_label(&["Acme".into(), "Globex".into(), "Initech".into()], "All"),
        "3 selected"
    );
}

/// Only genuinely colliding location names get qualified — an MSP's three "HQ"
/// entries are unpickable otherwise, but a unique name must stay as it is.
#[test]
fn only_ambiguous_location_names_are_qualified_by_organization() {
    let orgs = vec![org(1, "Acme"), org(2, "Globex")];
    let locations = vec![loc(10, "HQ", 1), loc(20, "HQ", 2), loc(30, "Depot", 1)];
    let names: Vec<String> = disambiguate_locations(&locations, &orgs)
        .into_iter()
        .map(|l| l.name)
        .collect();
    assert_eq!(
        names,
        vec![
            "HQ \u{00b7} Acme".to_string(),
            "HQ \u{00b7} Globex".to_string(),
            "Depot".to_string(),
        ]
    );
    // Ids survive the rewrite — they are what the selection is keyed on.
    assert_eq!(
        disambiguate_locations(&locations, &orgs)
            .iter()
            .map(|l| l.id)
            .collect::<Vec<_>>(),
        vec![10, 20, 30]
    );
}

/// A compliance report must never print "100%" for a fleet that isn't clean.
/// Mirrors the backend assertion on `rows::format_pct`, value for value.
#[test]
fn a_compliance_percentage_never_rounds_up_to_a_hundred() {
    assert_eq!(format_pct(100.0), "100.0%");
    assert_eq!(format_pct(99.96), "99.9%");
    assert_eq!(format_pct(99.9), "99.9%");
    assert_eq!(format_pct(94.64), "94.6%");
    assert_eq!(format_pct(87.5), "87.5%");
    assert_eq!(format_pct(0.04), "0.0%");
}

/// The scope sentence must name both things a bare percentage hides. Mirrors the
/// backend's `rows::compliance_scope_note`, which the workbook and report print.
#[test]
fn the_scope_note_states_the_population_and_the_families() {
    let both = PatchFamilies {
        os: true,
        software: true,
    };
    assert_eq!(
        compliance_scope_note(0, 0, both),
        "Compliance covers online Windows, macOS and Linux devices only."
    );
    assert_eq!(
        compliance_scope_note(1, 0, both),
        "Compliance covers online Windows, macOS and Linux devices only \
         (1 offline device excluded)."
    );
    assert_eq!(
        compliance_scope_note(0, 1, both),
        "Compliance covers online Windows, macOS and Linux devices only \
         (1 non-patchable device excluded)."
    );
    assert_eq!(
        compliance_scope_note(3, 12, both),
        "Compliance covers online Windows, macOS and Linux devices only \
         (3 offline and 12 non-patchable devices excluded)."
    );
    assert_eq!(
        compliance_scope_note(
            12,
            0,
            PatchFamilies {
                os: true,
                software: false
            }
        ),
        "Compliance covers online Windows, macOS and Linux devices only \
         (12 offline devices excluded), and counts OS patches only."
    );
    // A missing `patchFamilies` on the wire defaults to neither family, which
    // must read as an incomplete scope rather than a silent whole-backlog claim.
    assert!(compliance_scope_note(0, 0, PatchFamilies::default()).contains("no patch families"));
}

#[test]
fn filter_chips_emits_only_non_default_facets() {
    // A default snapshot (no facets, ALL/empty) yields no chips.
    assert!(filter_chips(&AppliedFilters::default()).is_empty());

    let scope_only = AppliedFilters {
        organizations: vec!["Acme".to_string()],
        patch_type: "ALL".to_string(),
        ..Default::default()
    };
    let chips = filter_chips(&scope_only);
    assert_eq!(chips.len(), 1);
    assert_eq!(chips[0].label, "Org: Acme");
    assert!(!chips[0].patch);

    let full = AppliedFilters {
        organizations: vec!["Acme".to_string(), "Globex".to_string()],
        locations: vec!["HQ".to_string()],
        roles: vec!["Server".to_string()],
        device_groups: vec!["Ring 1".to_string()],
        os_types: vec!["Windows Server".to_string()],
        os_name: Some("2022".to_string()),
        patch_type: "OS".to_string(),
        statuses: vec!["INSTALLED".to_string()],
        severities: vec!["Critical".to_string()],
        search: Some("KB5040434".to_string()),
        exploited_only: true,
        detected_window: "7".to_string(),
        detected_after: String::new(),
        detected_before: String::new(),
        install_window: Some("last 30d".to_string()),
    };
    let chips = filter_chips(&full);
    let labels: Vec<&str> = chips.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels,
        vec![
            // One chip per facet, listing every selection in it.
            "Org: Acme, Globex",
            "Location: HQ",
            "Role: Server",
            "Group: Ring 1",
            "OS Type: Windows Server",
            "OS name: 2022",
            "Type: OS",
            "Status: Installed",
            "Severity: Critical",
            "Search: KB5040434",
            "Known exploited only",
            "First seen: last 7 days",
            "Install history: last 30d",
        ]
    );
    // The first seven facets reach every tab (Type included: only the families
    // fetched are in the fleet rollups); the rest narrow the rows only.
    assert!(chips.iter().take(7).all(|c| !c.patch));
    assert!(chips.iter().skip(7).all(|c| c.patch));
}

/// The note above the Patches table speaks only when the marks are missing for a
/// reason the operator did not choose, or when the filter they did choose can
/// match nothing.
#[test]
fn the_exploit_note_explains_missing_marks_and_nothing_else() {
    let status = |state: &str| ExploitDataStatus {
        state: state.into(),
        sentence: format!("{state} sentence"),
    };
    assert_eq!(exploit_note(&status("ready"), true), None);
    assert_eq!(
        exploit_note(&status("off"), false),
        None,
        "a deliberate choice"
    );
    assert_eq!(exploit_note(&status("off"), true), Some("off sentence"));
    assert_eq!(
        exploit_note(&status("loading"), false),
        Some("loading sentence")
    );
    assert_eq!(
        exploit_note(&status("unavailable"), false),
        Some("unavailable sentence")
    );
    assert_eq!(
        exploit_note(&ExploitDataStatus::default(), true),
        None,
        "an older backend sends no state"
    );
    assert!(exploited_title(Some("CVE-2026-21002")).starts_with("CVE-2026-21002\n\n"));
    assert_eq!(exploited_title(None), EXPLOITED_HELP);
}

#[test]
fn the_exploited_filter_reaches_the_query() {
    let on = filter_params(FilterInputs {
        exploited_only: true,
        ..Default::default()
    });
    assert!(on.exploited_only);
    assert!(!filter_params(FilterInputs::default()).exploited_only);
}

/// Mirrors the backend's `Cves` sort: exploited first, then the most CVEs, then
/// rows the data does not cover.
#[test]
fn the_cves_sort_puts_exploited_and_larger_counts_first() {
    let mut rows = vec![
        sortable("none", "Critical", None),
        sortable("few", "Critical", None),
        sortable("exploited", "Critical", None),
        sortable("many", "Critical", None),
    ];
    rows[1].cve_count = Some(2);
    rows[2].cve_count = Some(1);
    rows[2].exploited_cves = Some("CVE-2026-21002".into());
    rows[3].cve_count = Some(40);
    sort_patch_rows(
        &mut rows,
        RowSort {
            key: RowSortKey::Cves,
            desc: false,
        },
    );
    let order: Vec<&str> = rows.iter().map(|r| r.device_name.as_str()).collect();
    assert_eq!(order, ["exploited", "many", "few", "none"]);
}

fn exposure(fixed_by: &[&str], covering: &[&str]) -> CveExposure {
    CveExposure {
        cve: "CVE-2026-20001".into(),
        title: None,
        exploited: true,
        kev: None,
        fixed_by: fixed_by.iter().map(|s| s.to_string()).collect(),
        covering: covering.iter().map(|s| s.to_string()).collect(),
        devices: Vec::new(),
        devices_total: 0,
        sentence: String::new(),
    }
}

/// The CVE search names the later updates apart from the fixes, says CISA's dates
/// and ransomware use, and says when its device list is only a prefix.
#[test]
fn the_cve_search_lines_say_what_the_answer_covers() {
    assert_eq!(
        newer_updates(&exposure(&["KB2"], &["KB1", "KB2", "KB3"])),
        ["KB1", "KB3"]
    );
    assert!(newer_updates(&exposure(&["KB2"], &["KB2"])).is_empty());

    let kev = KevEntry {
        date_added: "2026-10-14".into(),
        due_date: "2026-11-04".into(),
        ransomware: true,
    };
    let line = kev_line(&kev);
    assert!(
        line.contains("since 2026-10-14") && line.contains("by 2026-11-04"),
        "{line}"
    );
    assert!(
        line.ends_with("Known to be used in ransomware campaigns."),
        "{line}"
    );
    assert!(
        !kev_line(&KevEntry {
            ransomware: false,
            ..kev
        })
        .contains("ransomware")
    );

    assert_eq!(exposure_cap_note(10, 10), None);
    assert_eq!(
        exposure_cap_note(1_000, 1_234).as_deref(),
        Some("Showing the first 1,000 of 1,234 devices.")
    );
}

/// Builds an `AuthStatus` in the state the named step leaves it in.
fn auth(authenticated: bool, actions_enabled: bool, write_enabled: bool) -> AuthStatus {
    AuthStatus {
        authenticated,
        instance_base_url: "https://app.ninjarmm.com".into(),
        actions_enabled,
        write_enabled,
        scope_known: true,
    }
}

#[test]
fn blocked_reason_clears_as_the_operator_completes_each_step() {
    // The reported bug, walked step by step. Each of these used to be computed
    // once at startup and cached, so the verdict from step 1 stayed on screen
    // through steps 2 and 3.
    let signed_out = action_blocked_reason(false, false, Some(&auth(false, false, false)));
    assert_eq!(signed_out.as_deref(), Some("Sign in to run patch actions."));

    // 2. Signed in, actions still off in Settings — the message must move on
    // from "sign in", which is now done.
    let signed_in = action_blocked_reason(false, false, Some(&auth(true, false, false)));
    assert_eq!(
        signed_in.as_deref(),
        Some("Patch actions are disabled — enable them in Settings.")
    );

    // 3. Actions enabled but the grant predates them (read-only refresh token).
    let read_only = action_blocked_reason(false, false, Some(&auth(true, true, false)));
    assert!(read_only.is_some_and(|r| r.contains("read-only")));

    // 4. Fully authorized — nothing blocks.
    assert!(action_blocked_reason(false, false, Some(&auth(true, true, true))).is_none());
}

#[test]
fn blocked_reason_distinguishes_unknown_scope_from_denied_scope() {
    // scope_known == false means "we couldn't read the grant", not "denied" —
    // telling the operator their consent was wrong would be a lie.
    let mut unknown = auth(true, true, false);
    unknown.scope_known = false;
    let reason = action_blocked_reason(false, false, Some(&unknown)).expect("blocked");
    assert!(reason.contains("Couldn't confirm"), "{reason}");
    assert!(!reason.contains("read-only"), "{reason}");
}

#[test]
fn blocked_reason_blocks_the_browser_demo_and_the_unknown_startup_state() {
    // web/demo wins over everything, including a fully authorized status.
    let authed = auth(true, true, true);
    for (web, demo) in [(true, false), (false, true)] {
        assert_eq!(
            action_blocked_reason(web, demo, Some(&authed)).as_deref(),
            Some("Patch actions run only in the desktop app.")
        );
    }
    // Before the first auth_status reply we don't know yet, so fail closed
    // rather than briefly offering actions the backend would reject.
    assert_eq!(
        action_blocked_reason(false, false, None).as_deref(),
        Some("Sign in to run patch actions.")
    );
}

#[test]
fn patch_key_identifies_a_patch_not_a_device() {
    // The reported bug: ticking one software patch marked every patch on that
    // device. Two different patches on the same device must key differently...
    let mut a = sortable("web-01", "Critical", None);
    a.device_id = 1;
    a.kb = Some("KB5040434".into());
    a.name = "Cumulative Update".into();
    let mut b = a.clone();
    b.kb = None;
    b.patch_type = "SOFTWARE".into();
    b.name = "Google Chrome 138".into();
    assert_ne!(patch_key(&a), patch_key(&b));

    // ...while the same patch on a different device keys the same, so the
    // by-patch grouped view and the flat view agree on identity.
    let mut same_patch_other_device = a.clone();
    same_patch_other_device.device_id = 2;
    same_patch_other_device.device_name = "web-02".into();
    assert_eq!(patch_key(&a), patch_key(&same_patch_other_device));
}

#[test]
fn patch_key_separator_cannot_be_forged_by_a_name() {
    // A KB-less patch whose name embeds the separator must not collide with a
    // genuine KB'd patch of the same type.
    let mut real = sortable("web-01", "Critical", None);
    real.patch_type = "OS".into();
    real.kb = Some("KB1".into());
    real.name = "Update".into();
    let mut forged = real.clone();
    forged.kb = None;
    forged.name = "KB1\u{1f}Update".into();
    assert_ne!(patch_key(&real), patch_key(&forged));
}

fn selection(patches: Vec<SelectedPatch>) -> DeviceSelection {
    DeviceSelection {
        name: "srv".into(),
        organization: "Org".into(),
        offline: false,
        patches: patches
            .into_iter()
            .enumerate()
            .map(|(i, p)| (format!("k{i}"), p))
            .collect(),
    }
}

fn os(kb: &str) -> SelectedPatch {
    SelectedPatch {
        kb: Some(kb.into()),
        name: "Cumulative Update".into(),
        is_os: true,
    }
}

fn sw(name: &str) -> SelectedPatch {
    SelectedPatch {
        kb: None,
        name: name.into(),
        is_os: false,
    }
}

/// The whole point of the remediation kinds: each device is told to install the
/// patches ticked *on it*, and only from its own family.
#[test]
fn remediation_targets_are_per_device_and_per_family() {
    let selected = BTreeMap::from([
        (1, selection(vec![os("KB5040434"), os("KB5041580")])),
        (2, selection(vec![os("KB5041580"), sw("Google Chrome")])),
        (3, selection(vec![sw("7-Zip")])),
    ]);

    let os_targets = remediation_targets(&selected, ActionKind::OsPatchRemediate);
    assert_eq!(
        os_targets,
        BTreeMap::from([
            (1, vec!["KB5040434".to_string(), "KB5041580".into()]),
            (2, vec!["KB5041580".to_string()]),
        ]),
        "device 3 has no OS rows ticked, so it must not be dispatched to at all"
    );

    let sw_targets = remediation_targets(&selected, ActionKind::SoftwarePatchRemediate);
    assert_eq!(
        sw_targets,
        BTreeMap::from([
            (2, vec!["Google Chrome".to_string()]),
            (3, vec!["7-Zip".to_string()]),
        ]),
        "software is targeted by product title, since it carries no KB"
    );

    // A third-party row ticked under an OS remediation contributes nothing —
    // it has no KB, so it cannot be named in a kbAllowList.
    let only_software = BTreeMap::from([(1, selection(vec![sw("Google Chrome")]))]);
    assert!(remediation_targets(&only_software, ActionKind::OsPatchRemediate).is_empty());

    // ...and the native kinds have no target list at all.
    assert!(remediation_targets(&selected, ActionKind::OsPatchApply).is_empty());

    // The hand-picked script's "Target only the selected KBs" goes through the
    // same function, so it cannot drift back to a batch-wide union.
    assert_eq!(targets_by_device(&selected, true), os_targets);
}

/// An OS row with no KB (rare, but the feed allows it) cannot be targeted, and
/// must not become an empty entry that dispatches an install of nothing.
#[test]
fn remediation_targets_drop_untargetable_rows() {
    let blank = SelectedPatch {
        kb: Some("   ".into()),
        name: "Unnamed".into(),
        is_os: true,
    };
    let missing = SelectedPatch {
        kb: None,
        name: "Unnamed".into(),
        is_os: true,
    };
    let selected = BTreeMap::from([
        (1, selection(vec![blank, missing])),
        (2, selection(vec![os("KB1")])),
    ]);
    assert_eq!(
        remediation_targets(&selected, ActionKind::OsPatchRemediate),
        BTreeMap::from([(2, vec!["KB1".to_string()])])
    );
}

#[test]
fn remediation_summary_counts_distinct_patches_not_dispatches() {
    // One KB ticked on three devices is one patch, not three.
    let targets = BTreeMap::from([
        (1, vec!["KB1".to_string()]),
        (2, vec!["KB1".to_string()]),
        (3, vec!["KB1".to_string(), "KB2".into()]),
    ]);
    assert_eq!(
        remediation_summary(ActionKind::OsPatchRemediate, &targets).as_deref(),
        Some("OS: 2 patches on 3 devices")
    );
    assert_eq!(
        remediation_summary(ActionKind::SoftwarePatchRemediate, &BTreeMap::new()),
        None,
        "a family with nothing ticked renders no chip"
    );
}

/// OS rows with no KB (macOS, Linux) are dropped from "Selected OS"; the bar says
/// so rather than showing a target count smaller than what was ticked.
#[test]
fn ticked_os_rows_without_a_kb_are_called_out() {
    let no_kb = SelectedPatch {
        kb: None,
        name: "macOS Sonoma 14.7".into(),
        is_os: true,
    };
    let selected = BTreeMap::from([
        (1, selection(vec![os("KB5040434"), no_kb.clone()])),
        (2, selection(vec![no_kb, sw("7-Zip 24.08")])),
    ]);
    let note = untargetable_os_note(&selected).expect("two rows lack a KB");
    assert!(
        note.starts_with("2 ticked OS rows have no KB number"),
        "{note}"
    );

    // Software rows never carry a KB and are targeted by title: not counted.
    let fine = BTreeMap::from([(1, selection(vec![os("KB1"), sw("7-Zip 24.08")]))]);
    assert_eq!(untargetable_os_note(&fine), None);
}

fn planned(id: i64, name: &str) -> PlannedTarget {
    PlannedTarget {
        device_id: id,
        device_name: name.into(),
        organization: "Org".into(),
        offline: false,
    }
}

/// The confirm dialog's targets in words: software travels base64-encoded, so
/// without these lines the operator could not read what a device would install.
#[test]
fn target_lines_spell_out_each_devices_own_targets_in_plan_order() {
    let eligible = vec![planned(2, "srv-b"), planned(1, "srv-a")];
    let mut req = ActionRequest::new(ActionKind::SoftwarePatchRemediate, vec![1, 2]);
    req.device_targets = BTreeMap::from([
        (1, vec!["Google Chrome 141.0.7390.55".to_string()]),
        (2, vec!["7-Zip 24.08".to_string(), "Zoom 6.2".to_string()]),
    ]);
    assert_eq!(
        target_lines(&req, &eligible),
        vec![
            "srv-b → 7-Zip 24.08, Zoom 6.2".to_string(),
            "srv-a → Google Chrome 141.0.7390.55".to_string(),
        ]
    );

    // A KB-targeted script names the device it would send an empty list.
    let mut script = ActionRequest::new(ActionKind::Script, vec![1, 2]);
    script.device_targets = BTreeMap::from([(1, vec!["KB5040434".to_string()])]);
    assert_eq!(
        target_lines(&script, &eligible),
        vec![
            "srv-b → nothing — an empty list".to_string(),
            "srv-a → KB5040434".to_string(),
        ]
    );
    // ...but typed parameters are sent verbatim, so there is no list to describe.
    script.parameters = Some("-Verbose".into());
    assert!(target_lines(&script, &eligible).is_empty());

    // A native endpoint sends no list at all.
    let mut apply = ActionRequest::new(ActionKind::OsPatchApply, vec![1, 2]);
    apply.device_targets = req.device_targets.clone();
    assert!(target_lines(&apply, &eligible).is_empty());
}

/// Dry run or live is said up front, and a native action planned with Dry run
/// ticked says it runs for real anyway.
#[test]
fn the_confirm_dialog_says_whether_it_is_a_dry_run() {
    let (text, wide) = confirm_mode_line(ActionKind::OsPatchRemediate, true, true).unwrap();
    assert!(text.starts_with("Dry run") && !wide, "{text}");
    let (text, wide) = confirm_mode_line(ActionKind::SoftwarePatchRemediate, false, false).unwrap();
    assert!(text.starts_with("Live") && wide, "{text}");
    for kind in [ActionKind::OsPatchApply, ActionKind::Reboot] {
        let (text, wide) = confirm_mode_line(kind, false, true).unwrap();
        assert!(text.contains("doesn't apply") && wide, "{kind:?}: {text}");
        assert_eq!(confirm_mode_line(kind, false, false), None, "{kind:?}");
    }
    // A scan changes nothing either way.
    assert_eq!(
        confirm_mode_line(ActionKind::OsPatchScan, false, true),
        None
    );
}

#[test]
fn the_dispatch_toast_says_where_a_dry_runs_report_is() {
    assert_eq!(dispatch_toast(3, 0, 0, false), "Dispatched to 3 devices");
    assert_eq!(
        dispatch_toast(3, 0, 1, false),
        "Dispatched to 3 devices; 1 skipped"
    );
    let dry = dispatch_toast(2, 0, 1, true);
    assert!(
        dry.starts_with("Dry run sent to 2 devices; 1 skipped"),
        "{dry}"
    );
    assert!(dry.contains("NinjaOne activity"), "{dry}");
}

#[test]
fn a_rejected_batch_is_not_announced_as_dispatched() {
    let all = dispatch_toast(0, 25, 0, false);
    assert!(
        all.starts_with("Nothing was sent: NinjaOne rejected the request for 25 devices"),
        "{all}"
    );
    assert!(!all.contains("Dispatched"), "{all}");
    let some = dispatch_toast(3, 2, 1, false);
    assert!(
        some.starts_with("Dispatched to 3 devices; 2 rejected; 1 skipped"),
        "{some}"
    );
    assert!(some.contains("Jobs tab"), "{some}");
}

#[test]
fn a_batch_stopped_before_any_send_is_not_announced_as_dispatched() {
    for dry_run in [false, true] {
        assert_eq!(
            dispatch_toast(0, 0, 25, dry_run),
            "Nothing was sent: 25 devices skipped. The Jobs tab has each device's reason."
        );
    }
    assert!(dispatch_toast_is_error(0, 0));
    assert!(dispatch_toast_is_error(3, 2));
    // Some went out, so the rest are only counted.
    assert_eq!(
        dispatch_toast(3, 0, 22, false),
        "Dispatched to 3 devices; 22 skipped"
    );
    assert!(!dispatch_toast_is_error(3, 0));
}

#[test]
fn kb_targeting_summary_says_per_device() {
    let targets = BTreeMap::from([
        (1, vec!["KB1".to_string(), "KB2".into()]),
        (2, vec!["KB2".to_string()]),
    ]);
    let s = kb_targeting_summary(&targets);
    assert!(s.contains("only its own KBs"), "{s}");
    assert!(s.contains("2 distinct KBs across 2 devices"), "{s}");

    assert!(kb_targeting_summary(&BTreeMap::new()).contains("empty allow list"));
}

#[test]
fn kind_disabled_reason_distinguishes_no_script_from_no_selection() {
    // Unconfigured wins: it is the one the operator must fix first, and it is
    // true regardless of what they tick.
    let why = kind_disabled_reason(ActionKind::OsPatchRemediate, false, 3).unwrap();
    assert!(why.contains("No OS remediation script configured"), "{why}");
    assert!(why.contains("Settings → Patch actions"), "{why}");

    let why = kind_disabled_reason(ActionKind::SoftwarePatchRemediate, true, 0).unwrap();
    assert!(why.contains("No software patches selected"), "{why}");

    assert_eq!(
        kind_disabled_reason(ActionKind::OsPatchRemediate, true, 1),
        None
    );
    // The native kinds are never gated on either.
    assert_eq!(
        kind_disabled_reason(ActionKind::OsPatchApply, false, 0),
        None
    );
    assert_eq!(kind_disabled_reason(ActionKind::Reboot, false, 0), None);
}
/// A remediation dispatches only to devices with a ticked patch **of its own
/// family**. Handing a device with only software rows ticked an empty OS allow
/// list produces a job that reports success having installed nothing — and the
/// operator sees a green row.
#[test]
fn a_remediation_skips_devices_with_nothing_ticked_of_its_family() {
    let mut selected = BTreeMap::new();
    selected.insert(1, selection(vec![os("KB5040434")]));
    selected.insert(2, selection(vec![sw("Google Chrome")]));

    let req = build_action_request(
        ActionKind::OsPatchRemediate,
        &selected,
        &RunOptions::default(),
    );

    assert_eq!(
        req.device_ids,
        vec![1],
        "device 2 has no OS patch ticked, so it must not be dispatched to at all"
    );
    assert_eq!(req.device_targets.len(), 1);
    assert!(!req.device_targets.contains_key(&2));

    // ...and the software remediation is the mirror image.
    let req = build_action_request(
        ActionKind::SoftwarePatchRemediate,
        &selected,
        &RunOptions::default(),
    );
    assert_eq!(req.device_ids, vec![2]);
}

/// A hand-picked script keeps every selected device: the operator chose them, and
/// the script may do something useful with no target list. `plan()` warns about
/// the ones that get an empty one rather than silently dropping them.
#[test]
fn a_hand_picked_script_keeps_every_selected_device() {
    let mut selected = BTreeMap::new();
    selected.insert(1, selection(vec![os("KB5040434")]));
    selected.insert(2, selection(vec![sw("Google Chrome")]));

    let req = build_action_request(ActionKind::Script, &selected, &RunOptions::default());
    assert_eq!(req.device_ids, vec![1, 2]);
    assert!(
        req.device_targets.is_empty(),
        "no allow list unless KB targeting is on"
    );

    let opts = RunOptions {
        use_kb_targeting: true,
        ..RunOptions::default()
    };
    let req = build_action_request(ActionKind::Script, &selected, &opts);
    assert_eq!(req.device_ids, vec![1, 2]);
    assert!(req.device_targets.contains_key(&1));
}

/// A button's four reasons stack in a fixed order, and a later check is not run
/// (so, inside a `Memo`, not tracked) once an earlier one has spoken.
#[test]
fn action_button_reason_stacks_in_order_and_stops_early() {
    use std::cell::Cell;
    let kind = ActionKind::OsPatchRemediate;
    let walked = Cell::new(0);
    let targets = || {
        walked.set(walked.get() + 1);
        0
    };
    let dry = || Some("dry".to_string());

    let why = action_button_reason(
        Some("blocked".into()),
        SelectionSource::PatchRows,
        kind,
        || true,
        targets,
        dry,
    );
    assert_eq!(why.as_deref(), Some("blocked"));
    assert_eq!(walked.get(), 0, "a blocked bar never walks the selection");

    let why = action_button_reason(None, SelectionSource::Devices, kind, || true, targets, dry)
        .expect("device selection cannot reach a remediation");
    assert!(why.contains("needs the patch rows"), "{why}");
    assert_eq!(walked.get(), 0);

    let why = action_button_reason(
        None,
        SelectionSource::PatchRows,
        kind,
        || true,
        targets,
        dry,
    )
    .expect("nothing of the family ticked");
    assert!(why.contains("No OS patches selected"), "{why}");
    assert_eq!(walked.get(), 1, "the kind's own check walks once");

    let why = action_button_reason(None, SelectionSource::PatchRows, kind, || true, || 2, dry);
    assert_eq!(why.as_deref(), Some("dry"), "dry run is the last word");
    assert_eq!(
        action_button_reason(
            None,
            SelectionSource::PatchRows,
            kind,
            || true,
            || 2,
            || None
        ),
        None
    );

    // A kind that is not a remediation never consults the script or the targets.
    let why = action_button_reason(
        None,
        SelectionSource::PatchRows,
        ActionKind::OsPatchScan,
        || false,
        targets,
        || None,
    );
    assert_eq!(why, None);
    assert_eq!(walked.get(), 1);
}

/// The three shared run options reach every `runs_a_script()` kind and no other.
/// The native endpoints take no parameters, have no preview mode and run as
/// NinjaOne's agent, so setting them there would claim protection they cannot
/// give — which is exactly what the labelled options rows in the ActionBar say.
#[test]
fn shared_run_options_reach_script_kinds_only() {
    let mut selected = BTreeMap::new();
    selected.insert(1, selection(vec![os("KB5040434")]));
    let opts = RunOptions {
        dry_run: true,
        run_as: "SYSTEM".into(),
        script_reboot: RebootChoice::Auto,
        ..RunOptions::default()
    };

    for kind in [ActionKind::Script, ActionKind::OsPatchRemediate] {
        let req = build_action_request(kind, &selected, &opts);
        assert!(req.dry_run, "{kind:?} runs a script, so dry run applies");
        assert_eq!(req.run_as.as_deref(), Some("SYSTEM"), "{kind:?}");
        assert_eq!(req.reboot, RebootChoice::Auto, "{kind:?}");
    }

    for kind in [
        ActionKind::OsPatchApply,
        ActionKind::OsPatchScan,
        ActionKind::Reboot,
    ] {
        let req = build_action_request(kind, &selected, &opts);
        assert!(!req.dry_run, "{kind:?} has no preview mode");
        assert_eq!(req.run_as, None, "{kind:?} runs as NinjaOne's agent");
    }
}

/// Every kind must describe its own reach, and the two that install more than the
/// operator ticked must say so. This is the affordance that replaced an 11px muted
/// group heading as the only thing distinguishing "installs the three KBs you
/// ticked" from "installs this device's entire approved backlog".
#[test]
fn every_action_states_its_blast_radius_and_the_wide_ones_say_so() {
    for kind in ActionKind::ALL {
        let radius = kind.blast_radius();
        assert!(!radius.is_empty(), "{kind:?} has no blast radius sentence");
        assert!(
            radius.ends_with('.'),
            "{kind:?} blast radius reads as a sentence in the confirm dialog"
        );
        if kind.exceeds_selection() {
            assert!(
                radius.contains("EVERY"),
                "{kind:?} reaches past the selection, so its sentence must say so \
                 in a way that survives being skimmed: {radius}"
            );
        }
        if !kind.is_mutating() {
            assert!(
                radius.contains("nothing"),
                "{kind:?} changes nothing and should say so: {radius}"
            );
        }
    }
    // Both native applies, and only those.
    let wide: Vec<_> = ActionKind::ALL
        .into_iter()
        .filter(|k| k.exceeds_selection())
        .collect();
    assert_eq!(
        wide.len(),
        2,
        "only the two native applies exceed the selection"
    );
}

/// A blank Run-as must not become `Some("")` — the backend hashes it into the
/// confirm token and would send an empty execution identity.
#[test]
fn a_blank_run_as_is_omitted_rather_than_sent_empty() {
    let mut selected = BTreeMap::new();
    selected.insert(1, selection(vec![os("KB5040434")]));
    let opts = RunOptions {
        run_as: "   ".into(),
        script_params: "  ".into(),
        ..RunOptions::default()
    };
    let req = build_action_request(ActionKind::Script, &selected, &opts);
    assert_eq!(req.run_as, None);
    assert_eq!(req.parameters, None);
}

/// These predicates decide whether the operator sees a confirmation dialog
/// and how the blast radius is described. They are a hand-mirrored copy of the
/// backend's `actions::ActionKind` with a doc comment as the only drift guard,
/// in a crate that had no test module outside this file — so a drifted mirror
/// silently dropped the warning that distinguishes Apply-all from Apply-selected.
#[test]
fn the_mirrored_action_predicates_match_the_backend_table() {
    // kind, is_mutating, is_remediation, runs_a_script, exceeds_selection
    let table = [
        (ActionKind::OsPatchScan, false, false, false, false),
        (ActionKind::SoftwarePatchScan, false, false, false, false),
        // The two native applies are the only kinds that reach past the selection:
        // NinjaOne has no per-patch apply endpoint.
        (ActionKind::OsPatchApply, true, false, false, true),
        (ActionKind::SoftwarePatchApply, true, false, false, true),
        (ActionKind::OsPatchRemediate, true, true, true, false),
        (ActionKind::SoftwarePatchRemediate, true, true, true, false),
        (ActionKind::Reboot, true, false, false, false),
        (ActionKind::Script, true, false, true, false),
    ];
    for (kind, mutating, remediation, script, wide) in table {
        assert_eq!(kind.is_mutating(), mutating, "{kind:?} is_mutating");
        assert_eq!(
            kind.is_remediation(),
            remediation,
            "{kind:?} is_remediation"
        );
        assert_eq!(kind.runs_a_script(), script, "{kind:?} runs_a_script");
        assert_eq!(kind.exceeds_selection(), wide, "{kind:?} exceeds_selection");
    }
    assert_eq!(
        table.len(),
        ActionKind::ALL.len(),
        "a new ActionKind must be added to this table — it is the only thing \
         asserting the frontend mirror still matches the backend"
    );
}
fn job_with(id: u64, state: JobState) -> JobReport {
    JobReport {
        id,
        state,
        ..job(ActionKind::OsPatchScan, false)
    }
}

/// The poller's event and the dispatch response both carry the batch's rows and
/// race each other; appending the response listed every job twice.
#[test]
fn merge_jobs_upserts_by_id_and_never_duplicates() {
    let mut jobs = vec![job_with(1, JobState::Queued), job_with(2, JobState::Queued)];
    // The event already advanced job 2 and delivered job 3...
    merge_jobs(
        &mut jobs,
        vec![
            job_with(2, JobState::Running),
            job_with(3, JobState::Queued),
        ],
    );
    // ...then the dispatch response arrives with the same batch.
    merge_jobs(
        &mut jobs,
        vec![
            job_with(2, JobState::Running),
            job_with(3, JobState::Queued),
        ],
    );
    let ids: Vec<u64> = jobs.iter().map(|j| j.id).collect();
    assert_eq!(ids, vec![1, 2, 3], "each id once, first-seen order kept");
    assert_eq!(jobs[1].state, JobState::Running, "replaced in place");

    merge_jobs(&mut jobs, vec![job_with(1, JobState::Completed)]);
    assert_eq!(jobs[0].state, JobState::Completed);
    assert_eq!(jobs.len(), 3);
}

/// The Jobs table builds a row's cells once per key, so the key must move with
/// every field a later report can change — or the row would show stale status.
#[test]
fn job_row_key_moves_with_every_mutable_column() {
    let base = job_with(1, JobState::Running);
    assert_eq!(job_row_key(&base), job_row_key(&base.clone()), "stable");
    let changed = [
        job_with(1, JobState::Completed),
        job_with(1, JobState::Failed("boom".into())),
        JobReport {
            exit_code: Some(1),
            ..base.clone()
        },
        JobReport {
            duration_seconds: Some(5),
            ..base.clone()
        },
        JobReport {
            activity_id: Some(9),
            ..base.clone()
        },
        JobReport {
            series_uid: Some("u".into()),
            ..base.clone()
        },
        JobReport {
            request: Some(JobRequest::default()),
            ..base.clone()
        },
        job_with(2, JobState::Running),
    ];
    for job in &changed {
        assert_ne!(job_row_key(job), job_row_key(&base), "{job:?}");
    }
    assert_ne!(
        job_row_key(&job_with(1, JobState::Failed("a".into()))),
        job_row_key(&job_with(1, JobState::Failed("b".into()))),
        "a new failure message is a new row"
    );
}

/// The dispatch response is a snapshot from when the POSTs returned; if the poller
/// already settled a job before that snapshot was merged, replaying it must not
/// roll the row back — the poller never re-sends a job it considers finished.
#[test]
fn a_terminal_job_is_never_rolled_back_by_a_later_snapshot() {
    let mut jobs = vec![
        job_with(1, JobState::Completed),
        job_with(2, JobState::Running),
    ];
    merge_jobs(
        &mut jobs,
        vec![job_with(1, JobState::Queued), job_with(2, JobState::Queued)],
    );
    assert_eq!(jobs[0].state, JobState::Completed, "terminal row kept");
    assert_eq!(
        jobs[1].state,
        JobState::Queued,
        "a non-terminal row still takes the latest report"
    );
    assert_eq!(jobs_in_flight(&jobs), 1);

    // Terminal to terminal still replaces (the response replaying a row its
    // dispatch event already settled).
    merge_jobs(
        &mut jobs,
        vec![job_with(1, JobState::Failed("exit 1".into()))],
    );
    assert_eq!(jobs[0].state, JobState::Failed("exit 1".into()));
}

/// The first `dispatching` event is what closes the confirmation, so it must count
/// only for a call in flight, and once. That the dialog does close is tested in
/// `state/actions.rs`.
#[test]
fn the_first_dispatching_event_of_a_call_in_flight_closes_the_confirmation() {
    let first = RunPhase::Checking.after_event("dispatching", 0, 10);
    assert!(RunPhase::Checking.confirmation_open());
    assert!(!first.confirmation_open());
    assert_eq!(first.progress(), Some(SendProgress { done: 0, total: 10 }));

    // Planning and re-planning are `Idle`, and so is a call whose session ended or
    // whose reply outran this event: a counter started then would never end.
    let late = RunPhase::Idle.after_event("dispatching", 3, 10);
    assert_eq!(late, RunPhase::Idle);
    assert_eq!(late.progress(), None);
    assert_eq!(
        RunPhase::Checking.progress(),
        None,
        "nothing has been sent while the backend re-plans"
    );
}

/// Only the dispatch stages move the count; the poller's ticks for an earlier batch
/// leave it where it was, and the batch's end takes it off the screen.
#[test]
fn the_dispatch_counter_ignores_poller_ticks() {
    let mid = RunPhase::Checking.after_event("dispatching", 3, 10);
    assert_eq!(mid.after_event("polling", 0, 0), mid);
    assert_eq!(mid.after_event("settled", 0, 0), mid);
    assert_eq!(
        RunPhase::Checking.after_event("polling", 0, 0),
        RunPhase::Checking,
        "an earlier batch's tick does not close the confirmation"
    );
    assert_eq!(
        mid.after_event("dispatching", 4, 10).progress(),
        Some(SendProgress { done: 4, total: 10 })
    );
    let ended = mid.after_event("dispatched", 10, 10);
    assert_eq!(ended, RunPhase::Sent);
    assert_eq!(ended.progress(), None);
    assert!(
        !ended.confirmation_open(),
        "the reply must not reset what was ticked since"
    );
    assert_eq!(ended.after_event("dispatching", 10, 10), RunPhase::Sent);
}

/// The counter counts devices dealt with, some of them skipped or rejected, so none
/// of these may call them sent; and the text a screen reader is given stays the same
/// for the whole batch.
#[test]
fn the_sending_texts_count_devices_done_and_say_how_to_stop() {
    let p = SendProgress {
        done: 37,
        total: 1500,
    };
    let on = sending_note(p, true);
    assert!(on.starts_with("Sending to 1,500 devices: 37 done."), "{on}");
    assert!(on.contains("Turning off Patch actions in Settings"), "{on}");
    let off = sending_note(p, false);
    assert!(off.starts_with("Sending to 1,500 devices: 37 done."));
    assert!(
        !off.contains("Turning off"),
        "asks for what is already done: {off}"
    );
    assert_eq!(sending_short(p), "Sending 37 of 1,500…");
    assert!(sending_announcement(1).starts_with("Sending to 1 device."));
}

/// The wording alone: the empty list does not deny a batch that has no row yet, and
/// "Clear finished" has a tooltip of its own while it is held back.
#[test]
fn the_jobs_tab_does_not_contradict_a_batch_being_sent() {
    assert!(no_jobs_text(false).starts_with("No actions dispatched yet."));
    assert!(!no_jobs_text(true).contains("No actions"));
    assert_ne!(clear_finished_title(true), clear_finished_title(false));
}

/// Devices of a batch still being sent have no job yet, and signing out skips them.
#[test]
fn signing_out_warns_about_devices_not_sent_yet() {
    let sending = |done| Some(SendProgress { done, total: 10 });
    assert_eq!(sign_out_warning(0, None), None);
    assert_eq!(sign_out_warning(0, sending(10)), None);
    assert_eq!(
        sign_out_warning(1, None).as_deref(),
        Some("1 job still running will stop being tracked — sign out anyway?")
    );
    assert_eq!(
        sign_out_warning(0, sending(0)).as_deref(),
        Some("Up to 10 devices not sent yet will be skipped — sign out anyway?")
    );
    let both = sign_out_warning(4, sending(6)).expect("both apply");
    assert!(
        both.contains("4 jobs") && both.contains("up to 4 devices"),
        "{both}"
    );
}

/// A query that began while a batch was being sent can land after it ended, and
/// predates its last sends as much as the results it replaces.
#[test]
fn a_query_begun_before_a_batch_ended_does_not_clear_the_stale_banner() {
    assert!(result_is_current(2, 2));
    assert!(!result_is_current(3, 2));
}

/// `Unknown` is an ambiguous dispatch still being polled, so it holds the update
/// back like a running job does.
#[test]
fn jobs_in_flight_counts_every_non_terminal_state() {
    let jobs = vec![
        job_with(1, JobState::Queued),
        job_with(2, JobState::Running),
        job_with(3, JobState::Unknown("timed out".into())),
        job_with(4, JobState::Completed),
        job_with(5, JobState::Failed("exit 1".into())),
        job_with(6, JobState::TimedOut),
        job_with(7, JobState::Skipped("offline".into())),
    ];
    assert_eq!(jobs_in_flight(&jobs), 3);
    assert_eq!(jobs_in_flight(&[]), 0);
}

#[test]
fn update_waits_for_dispatch_and_for_jobs_in_flight() {
    assert!(update_blocked_reason(true, 0).is_some());
    let reason = update_blocked_reason(false, 2).expect("jobs running");
    assert!(reason.contains('2'), "names how many: {reason}");
    assert_eq!(update_blocked_reason(false, 0), None);
}

/// An auto-refresh keeps the selection, minus the rows it no longer lists.
#[test]
fn prune_keeps_only_ticked_rows_the_fresh_result_still_lists() {
    use crate::types::SelectionStatus;
    let kb1 = sel_row(10, "srv-a", Some("KB1"), "Patch 1", "OS");
    let kb2 = sel_row(10, "srv-a", Some("KB2"), "Patch 2", "OS");
    let other = sel_row(20, "srv-b", Some("KB1"), "Patch 1", "OS");
    let mut sel = BTreeMap::new();
    apply_row_selection(&mut sel, &kb1, true);
    apply_row_selection(&mut sel, &kb2, true);
    apply_row_selection(&mut sel, &other, true);
    let status = |device_id: i64, offline: bool, present: Vec<String>| SelectionStatus {
        device_id,
        in_scope: true,
        offline,
        needs_reboot: false,
        present,
    };

    let probes = selection_probes(&sel);
    // KB2 was installed; KB1 is still pending and the device went offline.
    let removed = prune_selection_from_status(
        &mut sel,
        &probes,
        &[status(10, true, vec![patch_key(&kb1)])],
    );
    assert_eq!(removed, 1);
    let device = &sel[&10];
    assert_eq!(device.patches.len(), 1);
    assert!(device.patches.contains_key(&patch_key(&kb1)));
    assert!(device.offline, "the offline flag follows the answer");
    assert!(sel.contains_key(&20), "other devices are untouched");

    // A device with nothing left leaves the selection entirely.
    assert_eq!(
        prune_selection_from_status(&mut sel, &probes, &[status(20, false, vec![])]),
        1
    );
    assert!(!sel.contains_key(&20));

    // An unselected device is a no-op.
    assert_eq!(
        prune_selection_from_status(
            &mut sel,
            &probes,
            &[status(99, false, vec![patch_key(&kb1)])]
        ),
        0
    );
}

/// The read is async: a row ticked while it was in flight was never asked about,
/// so its absence from the answer must not untick it — on a device that was
/// probed, on one that left the scope, and on one that was not probed at all.
#[test]
fn prune_spares_rows_ticked_after_the_probe_was_sent() {
    use crate::types::SelectionStatus;
    let probed = sel_row(10, "srv-a", Some("KB1"), "Patch 1", "OS");
    let gone = sel_row(10, "srv-a", Some("KB2"), "Patch 2", "OS");
    let late = sel_row(10, "srv-a", Some("KB3"), "Patch 3", "OS");
    let late_new_device = sel_row(30, "srv-c", Some("KB1"), "Patch 1", "OS");
    let mut sel = BTreeMap::new();
    apply_rows_selection(&mut sel, &[&probed, &gone], true);
    let probes = selection_probes(&sel);
    // Ticked while the read was in flight.
    apply_rows_selection(&mut sel, &[&late, &late_new_device], true);

    let answer = [
        SelectionStatus {
            device_id: 10,
            in_scope: true,
            offline: false,
            needs_reboot: false,
            present: vec![patch_key(&probed)],
        },
        // Answered although not probed (never happens today): still not touched.
        SelectionStatus {
            device_id: 30,
            in_scope: false,
            offline: false,
            needs_reboot: false,
            present: vec![],
        },
    ];
    assert_eq!(prune_selection_from_status(&mut sel, &probes, &answer), 1);
    let device = &sel[&10];
    assert!(device.patches.contains_key(&patch_key(&probed)));
    assert!(!device.patches.contains_key(&patch_key(&gone)));
    assert!(
        device.patches.contains_key(&patch_key(&late)),
        "a key absent from the probe is kept"
    );
    assert!(sel.contains_key(&30), "an unprobed device is kept");

    // Out of scope drops only what was probed on the device.
    let out = SelectionStatus {
        device_id: 10,
        in_scope: false,
        offline: false,
        needs_reboot: false,
        present: vec![],
    };
    assert_eq!(prune_selection_from_status(&mut sel, &probes, &[out]), 1);
    assert_eq!(
        sel[&10].patches.keys().cloned().collect::<Vec<_>>(),
        vec![patch_key(&late)]
    );
}

#[test]
fn group_selection_note_says_how_many_and_whether_capped() {
    assert_eq!(
        group_selection_note("KB1", 3, false),
        "Selected 3 patch rows in KB1."
    );
    let capped = group_selection_note("Chrome", 500, true);
    assert!(
        capped.contains("first 500") && capped.contains("more"),
        "{capped}"
    );
}

#[test]
fn trend_delta_is_signed_exactly_once() {
    assert_eq!(trend_delta_label(12.0, false), "+12");
    assert_eq!(trend_delta_label(-12.0, false), "-12");
    assert_eq!(trend_delta_label(1204.4, false), "+1,204");
    assert_eq!(trend_delta_label(0.3, false), "0", "rounds to no change");
    assert_eq!(trend_delta_label(0.44, true), "+0.4 pts");
    assert_eq!(trend_delta_label(-1.26, true), "-1.3 pts");
    assert_eq!(
        trend_delta_label(-0.04, true),
        "0.0 pts",
        "never a signed zero"
    );
}

#[test]
fn trend_verdict_follows_the_metric_direction_not_its_title() {
    use TrendVerdict::*;
    // Compliance: up is good.
    assert_eq!(trend_verdict(2.0, true, true), Better);
    assert_eq!(trend_verdict(-2.0, true, true), Worse);
    // Backlog counts: up is bad.
    assert_eq!(trend_verdict(5.0, false, false), Worse);
    assert_eq!(trend_verdict(-5.0, false, false), Better);
    // A change that prints as zero is not coloured as a movement.
    assert_eq!(trend_verdict(0.04, true, true), Flat);
    assert_eq!(trend_verdict(0.4, false, false), Flat);
    assert_eq!(Flat.css_class(), "trend-delta");
}

#[test]
fn a_capped_failure_list_says_how_many_more() {
    let group = |ids: &[i64], affected_devices: usize| FailureGroup {
        patch_type: "OS".into(),
        kb: None,
        name: "x".into(),
        severity: "Critical".into(),
        affected_devices,
        device_names: vec!["a".into(), "b".into()],
        device_ids: ids.to_vec(),
        latest_failure: None,
    };
    assert_eq!(more_devices_note(&group(&[7, 8], 2)), None);
    assert_eq!(
        more_devices_note(&group(&[7, 8], 1_502)).as_deref(),
        Some(" … and 1,500 more")
    );
    assert_eq!(
        failure_devices(&group(&[7, 8], 2)),
        [(7, "a".to_string()), (8, "b".to_string())]
    );
    // A name the list has no id for is still shown, as text.
    assert_eq!(
        failure_devices(&group(&[7], 2)),
        [(7, "a".to_string()), (ORPHAN_DEVICE_ID, "b".to_string())]
    );
}

/// The summary seeds the Needs Reboot list's first page; a page inside it is sliced
/// locally, the rest fetched — and a summary that carries the whole list (demo mode,
/// a small fleet) never fetches.
#[test]
fn a_reboot_page_is_seeded_until_it_runs_past_the_summary() {
    use RebootPage::*;
    assert_eq!(
        reboot_page_source(0, 100, 100, 450, false),
        Seeded { start: 0, end: 100 }
    );
    assert_eq!(
        reboot_page_source(1, 100, 100, 450, false),
        Fetch {
            offset: 100,
            limit: 100
        }
    );
    assert_eq!(
        reboot_page_source(4, 100, 100, 450, false),
        Fetch {
            offset: 400,
            limit: 50
        }
    );
    assert_eq!(
        reboot_page_source(3, 100, 450, 450, false),
        Seeded {
            start: 300,
            end: 400
        }
    );
    assert_eq!(
        reboot_page_source(0, 100, 0, 0, false),
        Seeded { start: 0, end: 0 }
    );
}

/// Sorted, even the first page is fetched unless the summary holds the whole list:
/// its hundred devices are the first hundred of the *unsorted* order, so sorting
/// them here would show one page of the wrong list. A list held whole is sorted
/// where it is; and a clicked column names its backend key by position.
#[test]
fn a_sorted_reboot_list_is_fetched_unless_the_summary_holds_all_of_it() {
    use RebootPage::*;
    assert_eq!(
        reboot_page_source(0, 100, 100, 450, true),
        Fetch {
            offset: 0,
            limit: 100
        }
    );
    assert_eq!(
        reboot_page_source(0, 100, 5, 5, true),
        Seeded { start: 0, end: 5 }
    );
    assert_eq!(
        reboot_page_source(3, 100, 450, 450, true),
        Seeded {
            start: 300,
            end: 400
        }
    );

    assert_eq!(reboot_sort_request(None), None);
    assert_eq!(
        reboot_sort_request(Some(ColumnSort { col: 5, desc: true })),
        Some(crate::types::RebootSort {
            key: crate::types::RebootSortKey::PendingPatches,
            desc: true
        })
    );
    assert_eq!(
        reboot_sort_request(Some(ColumnSort {
            col: REBOOT_HEADERS.len(),
            desc: false
        })),
        None,
        "a column the table does not have"
    );
    assert_eq!(REBOOT_HEADERS.len(), crate::types::RebootSortKey::ALL.len());
}

#[test]
fn chart_label_names_every_value() {
    assert_eq!(
        chart_label(
            "Compliance by OS",
            &[
                ("Windows".into(), "95%".into()),
                ("macOS".into(), "80%".into())
            ]
        ),
        "Compliance by OS: Windows 95%, macOS 80%"
    );
    assert_eq!(chart_label("Age", &[]), "Age: no data");
}

/// Arrow keys walk the tabs in on-screen order and wrap; Home/End jump.
#[test]
fn tab_keys_follow_the_aria_tabs_pattern() {
    assert!(tab_after_key(Tab::Patches, "ArrowRight") == Some(Tab::Failures));
    assert!(tab_after_key(Tab::Jobs, "ArrowRight") == Some(Tab::Patches));
    assert!(tab_after_key(Tab::Patches, "ArrowLeft") == Some(Tab::Jobs));
    assert!(tab_after_key(Tab::Reboot, "Home") == Some(Tab::Patches));
    assert!(tab_after_key(Tab::Reboot, "End") == Some(Tab::Jobs));
    assert!(tab_after_key(Tab::Reboot, "Enter").is_none());
    // Every tab is visited exactly once around the ring.
    let mut t = Tab::Patches;
    for expected in TAB_ORDER {
        assert!(t == expected);
        t = tab_after_key(t, "ArrowRight").unwrap();
    }
    assert!(t == Tab::Patches);
}

#[test]
fn install_window_applies_to_both_history_statuses() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(needs_install_window(&s(&["INSTALLED"])));
    assert!(
        needs_install_window(&s(&["FAILED"])),
        "the failure dashboard"
    );
    assert!(needs_install_window(&s(&["PENDING", "FAILED"])));
    assert!(!needs_install_window(&s(&["PENDING", "APPROVED"])));
    assert!(!needs_install_window(&[]));
}

/// A preset's saved bounds restore the First-seen control they came from.
#[test]
fn detected_window_fields_invert_the_saved_bounds() {
    let e = date_to_epoch;
    assert_eq!(
        detected_window_fields(Some(7), e("2026-01-01"), None),
        ("7".into(), String::new(), String::new()),
        "a relative window wins"
    );
    assert_eq!(
        detected_window_fields(None, e("2026-01-01"), e("2026-02-01")),
        ("custom".into(), "2026-01-01".into(), "2026-02-01".into())
    );
    assert_eq!(
        detected_window_fields(None, None, e("2026-02-01")),
        ("custom".into(), String::new(), "2026-02-01".into())
    );
    assert_eq!(
        detected_window_fields(None, None, None),
        (String::new(), String::new(), String::new())
    );
}

/// A custom instance selects Custom, and choosing Custom never blanks the URL.
#[test]
fn region_select_shows_custom_for_a_non_preset_url() {
    assert_eq!(
        preset_region("https://eu.ninjarmm.com"),
        Some("https://eu.ninjarmm.com")
    );
    assert_eq!(
        preset_region(" https://EU.ninjarmm.com/ "),
        Some("https://eu.ninjarmm.com"),
        "trailing slash and case are forgiven"
    );
    assert_eq!(preset_region("https://ninja.example.com"), None);

    assert_eq!(
        region_select_value("https://us2.ninjarmm.com", false),
        "https://us2.ninjarmm.com"
    );
    assert_eq!(
        region_select_value("https://ninja.example.com", false),
        REGION_CUSTOM,
        "used to fall back to North America (app)"
    );
    assert_eq!(
        region_select_value("https://us2.ninjarmm.com", true),
        REGION_CUSTOM,
        "picking Custom holds while the preset URL is edited"
    );
    assert!(
        preset_region(REGION_CUSTOM).is_none(),
        "the Custom value is not a URL"
    );
}

/// One severity table: the demo's group sort and the demo's row sort agree, and
/// raw NinjaOne values rank like their labels.
#[test]
fn severity_rank_accepts_labels_raw_values_and_aliases() {
    assert_eq!(severity_rank("Critical"), 7);
    assert_eq!(severity_rank("CRITICAL"), 7);
    assert_eq!(severity_rank("HIGH"), severity_rank("Important"));
    assert_eq!(severity_rank("MEDIUM"), severity_rank("Moderate"));
    assert_eq!(severity_rank("NONE"), severity_rank("Optional"));
    assert_eq!(severity_rank("whatever"), 0);
    for label in ["Critical", "Security", "Recommended", "Unknown"] {
        assert_eq!(sev_ordinal(label), 7 - severity_rank(label));
    }
}
// --- Dispatch guardrails: maintenance window, honest dry run, Apply-all preview ---

#[test]
fn window_times_round_trip_through_the_time_input() {
    assert_eq!(minutes_to_hhmm(0), "00:00");
    assert_eq!(minutes_to_hhmm(125), "02:05");
    assert_eq!(minutes_to_hhmm(1439), "23:59");
    assert_eq!(parse_hhmm("02:05"), Some(125));
    assert_eq!(parse_hhmm("23:59:00"), Some(1439), "seconds are tolerated");
    for m in [0u16, 1, 59, 60, 719, 1439] {
        assert_eq!(parse_hhmm(&minutes_to_hhmm(m)), Some(m));
    }
    // A cleared or garbled field keeps the stored time instead of becoming 00:00.
    for bad in ["", "24:00", "12:60", "noon", "12"] {
        assert_eq!(parse_hhmm(bad), None, "{bad:?}");
    }
}

#[test]
fn toggling_a_window_day_keeps_the_list_canonical() {
    assert_eq!(toggle_window_day(&[5, 1], 3, true), vec![1, 3, 5]);
    assert_eq!(toggle_window_day(&[1, 3, 5], 3, false), vec![1, 5]);
    // Idempotent both ways, and a duplicate in the input is folded.
    assert_eq!(toggle_window_day(&[1, 1, 5], 1, true), vec![1, 5]);
    assert_eq!(toggle_window_day(&[1, 5], 3, false), vec![1, 5]);
}

#[test]
fn the_window_summary_matches_the_backend_blocker_and_flags_a_wrap() {
    let a = ActionSettings::default();
    assert_eq!(window_summary(&a), "Mon/Tue/Wed/Thu/Fri 02:00–05:00");
    let wrapping = ActionSettings {
        window_days: vec![6, 0],
        window_start_minute: 22 * 60,
        window_end_minute: 4 * 60,
        ..ActionSettings::default()
    };
    assert_eq!(
        window_summary(&wrapping),
        "Sun/Sat 22:00–04:00 (wraps past midnight)"
    );
    let none = ActionSettings {
        window_days: vec![],
        ..ActionSettings::default()
    };
    assert!(window_summary(&none).starts_with("no days"));
}

#[test]
fn a_window_the_backend_would_refuse_is_flagged_before_save() {
    let ok = ActionSettings::default();
    assert_eq!(window_settings_problem(&ok), None);
    let zero = ActionSettings {
        window_end_minute: ok.window_start_minute,
        ..ok.clone()
    };
    assert!(window_settings_problem(&zero).is_some());
    let no_days = ActionSettings {
        require_maintenance_window: true,
        window_days: vec![],
        ..ok.clone()
    };
    assert!(window_settings_problem(&no_days).is_some());
    // Empty days are fine while the window isn't enforced.
    let unenforced = ActionSettings {
        window_days: vec![],
        ..ok
    };
    assert_eq!(window_settings_problem(&unenforced), None);
}

#[test]
fn the_override_is_offered_only_when_the_window_is_enforced_and_overridable() {
    let base = ActionSettings {
        enabled: true,
        require_maintenance_window: true,
        allow_window_override: true,
        ..ActionSettings::default()
    };
    assert!(window_override_offered(&base));
    for off in [
        ActionSettings {
            enabled: false,
            ..base.clone()
        },
        ActionSettings {
            require_maintenance_window: false,
            ..base.clone()
        },
        ActionSettings {
            allow_window_override: false,
            ..base.clone()
        },
    ] {
        assert!(!window_override_offered(&off), "{off:?}");
    }
}

/// A dry run only appends `dryRun=true`. A script that ignores it runs for real,
/// so the button must say so — but only when the UI actually knows.
#[test]
fn a_dry_run_disables_only_the_scripts_known_not_to_preview() {
    use ActionKind::*;
    // Known not to preview: disabled with a reason, for both script paths.
    for kind in [OsPatchRemediate, SoftwarePatchRemediate, Script] {
        let why = dry_run_disabled_reason(kind, true, Some(false), false).unwrap();
        assert!(why.contains("run for real"), "{kind:?}: {why}");
    }
    // Declared, unknown, or not a dry run: the backend decides, the button stays live.
    assert_eq!(
        dry_run_disabled_reason(OsPatchRemediate, true, Some(true), false),
        None
    );
    assert_eq!(
        dry_run_disabled_reason(OsPatchRemediate, true, None, false),
        None
    );
    assert_eq!(
        dry_run_disabled_reason(OsPatchRemediate, false, Some(false), false),
        None
    );
    // The native kinds never receive the flag (the request omits it for them).
    assert_eq!(
        dry_run_disabled_reason(OsPatchApply, true, Some(false), false),
        None
    );
    // A typed string cannot carry the toolkit's flag, whatever the script declares.
    let why = dry_run_disabled_reason(Script, true, Some(true), true).unwrap();
    assert!(why.contains("verbatim"), "{why}");
    // ...but a remediation kind has no typed string, so that input is irrelevant.
    assert_eq!(
        dry_run_disabled_reason(OsPatchRemediate, true, Some(true), true),
        None
    );
}

#[test]
fn the_dry_run_caveat_names_only_scripts_known_not_to_preview() {
    assert_eq!(dry_run_caveat(&[]), None);
    assert_eq!(
        dry_run_caveat(&[("OS remediation".into(), Some(true)), ("x".into(), None)]),
        None
    );
    let note = dry_run_caveat(&[
        ("OS remediation \"Install-Kbs\"".into(), Some(true)),
        ("software remediation \"Update-Apps\"".into(), Some(false)),
    ])
    .unwrap();
    assert!(
        note.contains("Update-Apps") && !note.contains("Install-Kbs"),
        "{note}"
    );
}

#[test]
fn the_apply_preview_states_what_will_and_will_not_install() {
    use crate::types::{ApplyPreview, ApplyPreviewDevice};
    let devices = vec![
        ApplyPreviewDevice {
            device_id: 1,
            device_name: "srv-a".into(),
            approved: 3,
            pending_manual: 0,
        },
        ApplyPreviewDevice {
            device_id: 2,
            device_name: "srv-b".into(),
            approved: 0,
            pending_manual: 2,
        },
    ];
    let p = ApplyPreview {
        family: "OS".into(),
        known: true,
        devices: devices.clone(),
        approved_total: 3,
        pending_manual_total: 2,
        data_fetched_at: Some("2026-07-29 10:00:00 UTC".into()),
    };
    let summary = apply_preview_summary(&p);
    assert!(
        summary.contains("install 3 approved OS patches across 2 devices"),
        "{summary}"
    );
    assert!(
        summary.contains("2 more pending approval will not install"),
        "{summary}"
    );
    assert!(summary.contains("2026-07-29 10:00:00 UTC"), "{summary}");

    assert_eq!(
        apply_preview_line(&devices[0]),
        "srv-a — 3 approved will install"
    );
    assert_eq!(
        apply_preview_line(&devices[1]),
        "srv-b — nothing approved — nothing will install; 2 pending approval"
    );

    // Cold cache: unknown, never "0 approved".
    let unknown = ApplyPreview {
        family: "software".into(),
        known: false,
        ..ApplyPreview::default()
    };
    let summary = apply_preview_summary(&unknown);
    assert!(
        summary.contains("unknown (patch data not loaded)"),
        "{summary}"
    );
    assert!(!summary.contains(" 0 "), "{summary}");
}

#[test]
fn the_confirm_dialog_says_how_current_online_status_is() {
    assert_eq!(
        device_status_as_of("2026-07-29 10:04:59 UTC"),
        "Online/offline status as of 10:04 UTC."
    );
    assert_eq!(
        device_status_as_of("yesterday"),
        "Online/offline status as of yesterday.",
        "an unexpected shape is shown whole"
    );
}

#[test]
fn the_audit_trail_names_the_instance_only_when_it_spans_several() {
    let at = |instance: &str| AuditRecord {
        instance: instance.into(),
        ..AuditRecord::default()
    };
    assert!(!audit_spans_instances(&[]));
    assert!(!audit_spans_instances(&[
        at("https://a"),
        at("https://a"),
        at("")
    ]));
    assert!(audit_spans_instances(&[
        at("https://a"),
        at(""),
        at("https://b")
    ]));
}

#[test]
fn the_audit_trail_marks_a_window_override() {
    assert_eq!(audit_mode_label(false, false), "Live");
    assert_eq!(audit_mode_label(false, true), "Live (window override)");
    assert_eq!(audit_mode_label(true, false), "Dry run");
}

#[test]
fn the_audit_trail_says_who_a_script_ran_as_and_why_a_reboot_was_asked_for() {
    let record = |run_as: Option<&str>, reason: Option<&str>| AuditRecord {
        run_as: run_as.map(str::to_string),
        reason: reason.map(str::to_string),
        ..AuditRecord::default()
    };
    assert_eq!(audit_run_note(&record(None, None)), None);
    assert_eq!(
        audit_run_note(&record(Some("system"), None)).as_deref(),
        Some("Run as System")
    );
    assert_eq!(
        audit_run_note(&record(None, Some("July cycle"))).as_deref(),
        Some("Reason: July cycle")
    );
}

// --- Needs Reboot tab: device-level selection ----------------------------------

fn reboot_device(id: i64, name: &str, offline: bool) -> DeviceSummary {
    DeviceSummary {
        device_id: id,
        device_name: name.into(),
        organization: "Contoso".into(),
        location: None,
        device_role: None,
        os_name: Some("Windows Server 2022".into()),
        offline,
        pending_count: 2,
        needs_reboot: true,
        reboot_reason: None,
        rollup_scope: crate::types::RollupScope::Included,
        pending_by_severity: crate::types::SeverityCounts::default(),
        past_sla: 0,
        urgent_past_sla: 0,
        failed_installs: None,
        last_contact: None,
        vulnerabilities: None,
    }
}

/// A device-level selection reaches only what acts on a device as a whole: reboot
/// and the two scans. Everything needing patch rows says why it is unavailable,
/// and the Patches tab's row selection keeps every kind.
#[test]
fn a_device_selection_reaches_only_reboot_and_the_scans() {
    for kind in ActionKind::ALL {
        let allowed = matches!(
            kind,
            ActionKind::Reboot | ActionKind::OsPatchScan | ActionKind::SoftwarePatchScan
        );
        assert_eq!(device_selection_allows(kind), allowed, "{kind:?}");
        assert_eq!(
            source_disabled_reason(SelectionSource::Devices, kind).is_none(),
            allowed,
            "{kind:?}"
        );
        assert_eq!(
            source_disabled_reason(SelectionSource::PatchRows, kind),
            None,
            "{kind:?}"
        );
    }
    let why = source_disabled_reason(SelectionSource::Devices, ActionKind::OsPatchRemediate)
        .expect("remediation needs rows");
    assert!(why.contains("Patches tab"), "{why}");
}

/// Ticking a device adds a device with no patch rows — nothing built from it can
/// target a patch — and the sentinel id never enters.
#[test]
fn ticking_a_reboot_device_selects_the_device_and_no_patch_rows() {
    let mut sel = BTreeMap::new();
    apply_device_selection(&mut sel, &reboot_device(7, "srv-7", true), true);
    apply_device_selection(&mut sel, &reboot_device(8, "srv-8", false), true);
    assert_eq!(sel.keys().copied().collect::<Vec<_>>(), vec![7, 8]);
    assert!(sel.values().all(|d| d.patches.is_empty()));
    assert!(sel[&7].offline);

    apply_device_selection(&mut sel, &reboot_device(7, "srv-7", true), false);
    assert_eq!(sel.keys().copied().collect::<Vec<_>>(), vec![8]);

    apply_device_selection(
        &mut sel,
        &reboot_device(ORPHAN_DEVICE_ID, "(no device)", false),
        true,
    );
    assert!(!sel.contains_key(&ORPHAN_DEVICE_ID));
}

/// The request from a device-level selection carries device ids and the reboot
/// options only — never a target list, never the script-only options, even when
/// those are set on the shared controls.
#[test]
fn a_device_selection_builds_a_device_level_request() {
    let mut sel = BTreeMap::new();
    apply_device_selection(&mut sel, &reboot_device(7, "srv-7", false), true);
    apply_device_selection(&mut sel, &reboot_device(9, "srv-9", true), true);
    let opts = RunOptions {
        use_kb_targeting: true,
        include_offline: true,
        dry_run: true,
        run_as: "SYSTEM".into(),
        script_reboot: RebootChoice::Auto,
        reboot_mode_forced: true,
        reason: "July cycle".into(),
        script_id: Some(5),
        script_params: "-Verbose".into(),
        ..RunOptions::default()
    };

    let req = build_device_action_request(ActionKind::Reboot, &sel, &opts).expect("reboot");
    assert_eq!(req.device_ids, vec![7, 9]);
    assert!(req.device_targets.is_empty());
    assert_eq!(req.reboot_mode, Some(RebootMode::Forced));
    assert_eq!(req.reason.as_deref(), Some("July cycle"));
    assert!(req.include_offline);
    assert!(!req.dry_run, "the native endpoints have no preview mode");
    assert_eq!(req.run_as, None);
    assert_eq!((req.script_id, req.parameters), (None, None));

    let scan =
        build_device_action_request(ActionKind::SoftwarePatchScan, &sel, &opts).expect("scan");
    assert_eq!(scan.device_ids, vec![7, 9]);
    assert_eq!(scan.reboot_mode, None);

    for kind in [
        ActionKind::OsPatchRemediate,
        ActionKind::SoftwarePatchRemediate,
        ActionKind::OsPatchApply,
        ActionKind::Script,
    ] {
        assert!(
            build_device_action_request(kind, &sel, &opts).is_none(),
            "{kind:?}"
        );
    }
}

/// An auto-refresh keeps the device selection minus the devices no longer flagged,
/// and takes their offline state from the fresh list.
#[test]
fn a_refresh_prunes_devices_that_no_longer_need_a_reboot() {
    let mut sel = BTreeMap::new();
    for d in [
        reboot_device(1, "a", false),
        reboot_device(2, "b", false),
        reboot_device(3, "c", false),
    ] {
        apply_device_selection(&mut sel, &d, true);
    }
    let status =
        |device_id: i64, offline: bool, needs_reboot: bool| crate::types::SelectionStatus {
            device_id,
            in_scope: true,
            offline,
            needs_reboot,
            present: vec![],
        };
    let answer = [
        status(1, true, true),
        status(2, false, false),
        status(3, false, true),
    ];
    assert_eq!(prune_device_level_from_status(&mut sel, &answer), 1);
    assert_eq!(sel.keys().copied().collect::<Vec<_>>(), vec![1, 3]);
    assert!(sel[&1].offline, "the fresh offline flag is taken");
    assert_eq!(
        prune_device_level_from_status(&mut sel, &[]),
        0,
        "a miss prunes nothing"
    );
    let gone = crate::types::SelectionStatus {
        in_scope: false,
        ..status(1, false, true)
    };
    assert_eq!(prune_device_level_from_status(&mut sel, &[gone]), 1);
    assert_eq!(sel.keys().copied().collect::<Vec<_>>(), vec![3]);
}

#[test]
fn the_device_page_header_reads_all_some_or_none() {
    let page = [reboot_device(1, "a", false), reboot_device(2, "b", false)];
    let mut sel = BTreeMap::new();
    assert_eq!(device_page_selection_state(&sel, &page), (false, false));
    apply_device_selection(&mut sel, &page[0], true);
    assert_eq!(device_page_selection_state(&sel, &page), (false, true));
    apply_device_selection(&mut sel, &page[1], true);
    assert_eq!(device_page_selection_state(&sel, &page), (true, false));
    assert_eq!(device_page_selection_state(&sel, &[]), (false, false));
}

#[test]
fn the_device_selection_summary_counts_devices_and_offline_only() {
    assert_eq!(device_selection_summary(0, 0), None);
    assert_eq!(
        device_selection_summary(1_200, 0).as_deref(),
        Some("1,200 devices selected")
    );
    assert_eq!(
        device_selection_summary(3, 1).as_deref(),
        Some("3 devices selected · 1 offline")
    );
}

// --- Jobs tab: retry ---------------------------------------------------------------

fn failed_job(id: u64, batch_id: u64, device_id: i64, targets: &[&str]) -> JobReport {
    JobReport {
        id,
        batch_id,
        device_id,
        device_name: format!("srv-{device_id}"),
        kind: ActionKind::OsPatchRemediate,
        detail: "Apply selected OS patches".into(),
        dry_run: true,
        state: JobState::Failed("400 not applicable".into()),
        request: Some(JobRequest {
            run_as: Some("SYSTEM".into()),
            reboot: RebootChoice::Auto,
            include_offline: true,
            targets: targets.iter().map(|t| t.to_string()).collect(),
            ..JobRequest::default()
        }),
        ..job(ActionKind::OsPatchRemediate, true)
    }
}

/// Only a definite failure is retryable. `Unknown` may already have acted — a
/// replay is exactly what `ReplaySafety::ActOnce` refuses — and a job still in
/// flight or finished has nothing to retry.
#[test]
fn only_a_definite_failure_with_a_recorded_request_is_retryable() {
    assert_eq!(retry_blocked_reason(&failed_job(1, 1, 7, &["KB1"])), None);

    let unrecorded = JobReport {
        request: None,
        ..failed_job(1, 1, 7, &["KB1"])
    };
    assert!(retry_blocked_reason(&unrecorded).is_some());

    for state in [
        JobState::Unknown("NinjaOne answered 502".into()),
        JobState::Queued,
        JobState::Running,
        JobState::Completed,
        JobState::TimedOut,
        JobState::Skipped("offline".into()),
    ] {
        let job = JobReport {
            state: state.clone(),
            ..failed_job(1, 1, 7, &["KB1"])
        };
        assert!(retry_blocked_reason(&job).is_some(), "{state:?}");
        assert!(retry_request(&[&job]).is_err(), "{state:?}");
    }
    let unknown = JobReport {
        state: JobState::Unknown("timeout".into()),
        ..failed_job(1, 1, 7, &["KB1"])
    };
    assert!(
        retry_blocked_reason(&unknown)
            .unwrap()
            .contains("never replayed")
    );
}

/// A settled job without a Retry says why in the cell; one still in flight, one
/// that completed and one that can be retried say nothing there.
#[test]
fn the_retry_cell_explains_only_a_settled_job_it_will_not_retry() {
    let with = |state: JobState| JobReport {
        state,
        ..failed_job(1, 1, 7, &["KB1"])
    };
    assert_eq!(retry_cell_note(&failed_job(1, 1, 7, &["KB1"])), None);
    for state in [JobState::Queued, JobState::Running, JobState::Completed] {
        assert_eq!(retry_cell_note(&with(state.clone())), None, "{state:?}");
    }
    for state in [JobState::TimedOut, JobState::Unknown("502".into())] {
        let note = retry_cell_note(&with(state)).unwrap();
        assert!(note.starts_with("Not retried: it may have run."), "{note}");
    }
    let note = retry_cell_note(&with(JobState::Skipped("offline".into()))).unwrap();
    assert!(note.starts_with("Not sent."), "{note}");
    let unrecorded = JobReport {
        request: None,
        ..failed_job(1, 1, 7, &["KB1"])
    };
    assert!(
        retry_cell_note(&unrecorded)
            .unwrap()
            .contains("not recorded")
    );
    // The cell has a note exactly when a settled, unfinished job has no Retry.
    for job in [
        failed_job(1, 1, 7, &["KB1"]),
        unrecorded,
        with(JobState::TimedOut),
        with(JobState::Unknown("502".into())),
        with(JobState::Skipped("offline".into())),
    ] {
        assert_eq!(
            retry_cell_note(&job).is_some(),
            retry_blocked_reason(&job).is_some(),
            "{:?}",
            job.state
        );
    }
}

/// A refused request keeps its method and URL behind Details: on one line they pushed
/// the Retry button out of the window. The pill says the state and the status code,
/// and NinjaOne's own reason is the line under it.
#[test]
fn a_jobs_status_is_a_short_pill_with_its_reason_apart() {
    let raw = "POST https://app.ninjarmm.com/v2/device/1042/patch/os/apply failed (400 Bad \
               Request): {\"resultCode\":\"PATCHING_DISABLED\",\"errorMessage\":\"Patching is \
               disabled by policy\"}";
    let t = job_status_text(&JobState::Failed(raw.into()));
    assert_eq!(t.pill, "Failed (400)");
    assert_eq!(
        t.note.as_deref(),
        Some("Patching is disabled by policy (PATCHING_DISABLED)")
    );
    assert_eq!(t.details.as_deref(), Some(raw));

    let refused = |body: &str| {
        job_status_text(&JobState::Failed(format!(
            "POST https://x/v2/y failed (403 Forbidden): {body}"
        )))
    };
    assert_eq!(
        refused(r#"{"resultCode":"NO_ACCESS"}"#).note.as_deref(),
        Some("NO_ACCESS")
    );
    assert_eq!(refused("denied").note.as_deref(), Some("denied"));
    for silent in ["", "{}", "[]", "<html>403</html>"] {
        let t = refused(silent);
        assert_eq!(
            (t.pill.as_str(), t.note),
            ("Failed (403)", None),
            "{silent}"
        );
        assert!(t.details.is_some());
    }

    // A word or two stays in the pill; a sentence wraps under it, whole.
    let t = job_status_text(&JobState::Failed("FAILURE".into()));
    assert_eq!((t.pill.as_str(), t.note), ("Failed: FAILURE", None));
    let why = "the maintenance window closed while the batch was being sent";
    let t = job_status_text(&JobState::Skipped(why.into()));
    assert_eq!(t.pill, "Skipped");
    assert_eq!(
        t.note.as_deref(),
        Some("The maintenance window closed while the batch was being sent")
    );
    assert_eq!(t.details, None);
    // Looks like the wrapper but names no request: shown as it came.
    let odd = "The install failed (again) on this device, see its log";
    let t = job_status_text(&JobState::Unknown(odd.into()));
    assert_eq!((t.pill.as_str(), t.note.as_deref()), ("Unknown", Some(odd)));
    for state in [
        JobState::Queued,
        JobState::Running,
        JobState::Completed,
        JobState::TimedOut,
        JobState::Failed(String::new()),
    ] {
        let t = job_status_text(&state);
        assert!(!t.pill.is_empty() && !t.pill.contains(':'), "{t:?}");
        assert_eq!((t.note, t.details), (None, None));
    }
}

/// The Jobs tab says what failed until the finished jobs are cleared.
#[test]
fn the_jobs_tab_badge_counts_what_failed() {
    assert_eq!(jobs_failed_badge(&[]), None);
    let quiet = [
        job_in(1, JobState::Completed),
        job_in(2, JobState::Running),
        job_in(3, JobState::Unknown("502".into())),
        job_in(4, JobState::Skipped("offline".into())),
    ];
    assert_eq!(jobs_failed_badge(&quiet), None);
    let mut jobs = quiet.to_vec();
    jobs.push(job_in(5, JobState::Failed("x".into())));
    jobs.push(job_in(6, JobState::Failed("y".into())));
    assert_eq!(jobs_failed_badge(&jobs).as_deref(), Some("2 failed"));
    jobs.push(job_in(7, JobState::TimedOut));
    assert_eq!(
        jobs_failed_badge(&jobs).as_deref(),
        Some("2 failed, 1 timed out")
    );
}

/// A retry is the original dispatch, rebuilt for the failed devices: each gets back
/// only its own targets, the recorded run-as / reboot / offline / dry-run choices,
/// no confirm token (so it must be planned and confirmed afresh) and never the
/// maintenance-window override.
#[test]
fn a_retry_rebuilds_the_original_request_for_each_failed_device() {
    let a = failed_job(1, 4, 7, &["KB500"]);
    let b = failed_job(2, 4, 8, &["KB600", "KB601"]);
    let req = retry_request(&[&a, &b]).expect("rebuilt");

    assert_eq!(req.kind, ActionKind::OsPatchRemediate);
    assert_eq!(req.device_ids, vec![7, 8]);
    assert_eq!(req.device_targets[&7], vec!["KB500".to_string()]);
    assert_eq!(
        req.device_targets[&8],
        vec!["KB600".to_string(), "KB601".to_string()]
    );
    assert_eq!(req.run_as.as_deref(), Some("SYSTEM"));
    assert_eq!(req.reboot, RebootChoice::Auto);
    assert!(req.include_offline && req.dry_run);
    assert!(!req.override_window, "a window override is never inherited");
    assert_eq!(
        req.confirm_token, None,
        "a retry is planned and confirmed afresh"
    );

    // A reboot keeps its mode and reason.
    let reboot = JobReport {
        kind: ActionKind::Reboot,
        dry_run: false,
        request: Some(JobRequest {
            reboot_mode: Some(RebootMode::Forced),
            reason: Some("July cycle".into()),
            ..JobRequest::default()
        }),
        ..failed_job(3, 5, 9, &[])
    };
    let req = retry_request(&[&reboot]).expect("reboot");
    assert_eq!(req.device_ids, vec![9]);
    assert!(req.device_targets.is_empty());
    assert_eq!(req.reboot_mode, Some(RebootMode::Forced));
    assert_eq!(req.reason.as_deref(), Some("July cycle"));
}

/// Jobs dispatched with different actions or options are never merged into one
/// request — one of them would silently run with the other's options.
#[test]
fn a_retry_refuses_to_merge_different_dispatches() {
    let a = failed_job(1, 4, 7, &["KB500"]);
    assert!(retry_request(&[]).is_err());

    let other_kind = JobReport {
        kind: ActionKind::OsPatchApply,
        ..failed_job(2, 4, 8, &[])
    };
    assert!(retry_request(&[&a, &other_kind]).is_err());

    let other_mode = JobReport {
        dry_run: false,
        ..failed_job(2, 4, 8, &["KB600"])
    };
    assert!(retry_request(&[&a, &other_mode]).is_err());

    let mut other_opts = failed_job(2, 4, 8, &["KB600"]);
    if let Some(r) = other_opts.request.as_mut() {
        r.run_as = Some("domain-admin".into());
    }
    assert!(retry_request(&[&a, &other_opts]).is_err());
}

/// "Retry failed" is offered per batch with two or more retryable jobs, newest
/// batch first; `Unknown` rows never count.
#[test]
fn retryable_batches_group_definite_failures_newest_first() {
    let jobs = vec![
        failed_job(1, 3, 7, &["KB1"]),
        failed_job(2, 3, 8, &["KB2"]),
        JobReport {
            state: JobState::Unknown("timeout".into()),
            ..failed_job(3, 3, 9, &["KB3"])
        },
        // A single failure is served by its own row's button.
        failed_job(4, 5, 7, &["KB4"]),
        failed_job(5, 6, 7, &["KB5"]),
        failed_job(6, 6, 8, &["KB6"]),
    ];
    let batches = retryable_batches(&jobs);
    assert_eq!(
        batches
            .iter()
            .map(|b| (b.batch_id, b.job_ids.clone()))
            .collect::<Vec<_>>(),
        vec![(6, vec![5, 6]), (3, vec![1, 2])]
    );
    assert_eq!(batches[0].detail, "Apply selected OS patches");
}

// --- SLA policy, device lists, first seen → installed ---------------------------

/// Blank clears a band back to the default; a number is clamped; junk keeps the
/// previous value rather than silently clearing an override.
#[test]
fn per_band_sla_inputs_parse_blank_as_default() {
    assert_eq!(parse_optional_days("", Some(7)), None);
    assert_eq!(parse_optional_days("  ", Some(7)), None);
    assert_eq!(parse_optional_days("14", None), Some(14));
    assert_eq!(parse_optional_days("0", None), Some(1));
    assert_eq!(parse_optional_days("99999", None), Some(MAX_SLA_DAYS));
    assert_eq!(parse_optional_days("abc", Some(7)), Some(7));
}

/// Each band's getter and setter reach the same, distinct field, and the wire
/// keys are the backend's.
#[test]
fn every_sla_band_reads_and_writes_its_own_field() {
    use crate::types::SlaBySeverity;
    let mut s = SlaBySeverity::default();
    for (i, (_, _, set)) in SlaBySeverity::BANDS.iter().enumerate() {
        *set(&mut s) = Some(i as i64 + 1);
    }
    for (i, (_, get, _)) in SlaBySeverity::BANDS.iter().enumerate() {
        assert_eq!(get(&s), Some(i as i64 + 1));
    }
    let json = serde_json::to_value(s).unwrap();
    for (i, key) in [
        "critical",
        "important",
        "security",
        "moderate",
        "recommended",
        "low",
        "optional",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(json[key], i as i64 + 1, "{key}");
    }
}

/// Mirrors `settings::SlaPolicy::describe`, which the exports print — including
/// the backend's own tests' strings, so the two spell the policy identically.
#[test]
fn the_sla_summary_matches_the_exports() {
    use crate::types::{SlaBySeverity, SlaExempt, SlaPolicy};
    let mut p = SlaPolicy::default();
    assert_eq!(
        sla_policy_summary(&p),
        "30 days (default); no SLA: Optional"
    );
    p.exempt = SlaExempt::NONE;
    assert_eq!(sla_policy_summary(&p), "30 days (default)");
    p.by_severity = SlaBySeverity {
        important: Some(14),
        critical: Some(1),
        ..SlaBySeverity::default()
    };
    assert_eq!(
        sla_policy_summary(&p),
        "30 days (default); Critical 1 day, Important 14 days"
    );
    assert_eq!(sla_days_for(&p, "Critical"), Some(1));
    assert_eq!(sla_days_for(&p, "important"), Some(14));
    assert_eq!(sla_days_for(&p, "Moderate"), Some(30), "no override");
    assert_eq!(sla_days_for(&p, "Unknown"), Some(30), "never overridable");
    p.by_severity.low = Some(90);
    p.exempt.low = true;
    p.exempt.optional = true;
    assert_eq!(
        sla_policy_summary(&p),
        "30 days (default); Critical 1 day, Important 14 days; no SLA: Low, Optional"
    );
    assert_eq!(
        sla_days_for(&p, "Low"),
        None,
        "its kept override applies to nothing"
    );
}

/// Mirrors `rows::SlaCutoffs::is_aged`: undated is past SLA, a No-SLA band never is.
#[test]
fn is_past_sla_never_flags_a_no_sla_band() {
    use crate::types::SlaPolicy;
    let p = SlaPolicy::default();
    let now = 100 * 86_400;
    let days_ago = |d: i64| Some(now - d * 86_400);
    assert!(is_past_sla(&p, "Critical", days_ago(31), now));
    assert!(!is_past_sla(&p, "Critical", days_ago(29), now));
    assert!(
        is_past_sla(&p, "Critical", None, now),
        "undated can't be shown recent"
    );
    assert!(!is_past_sla(&p, "Optional", days_ago(90), now));
    assert!(!is_past_sla(&p, "Optional", None, now), "no target to miss");
    assert!(is_past_sla(&p, "Unknown", days_ago(31), now));
}

/// The No-SLA switches are index-aligned with the SLA bands, which the Settings
/// form zips together, and each writes its own wire field.
#[test]
fn no_sla_bands_follow_the_sla_bands() {
    use crate::types::{SlaBySeverity, SlaExempt};
    for ((a, _, _), (b, _, _)) in SlaBySeverity::BANDS.iter().zip(SlaExempt::BANDS.iter()) {
        assert_eq!(a, b);
    }
    assert_eq!(SlaBySeverity::BANDS.len(), SlaExempt::BANDS.len());
    for (i, (label, get, set)) in SlaExempt::BANDS.iter().enumerate() {
        let mut e = SlaExempt::NONE;
        *set(&mut e) = true;
        assert!(get(&e), "{label}");
        let json = serde_json::to_value(e).unwrap();
        let on: Vec<&str> = json
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, v)| v.as_bool() == Some(true))
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(
            on,
            [label.to_lowercase()],
            "band {i} writes only its own field"
        );
    }
}

#[test]
fn a_capped_device_list_says_so() {
    use crate::types::DeviceBacklogList;
    let complete = DeviceBacklogList::default();
    assert_eq!(device_list_caption(&complete), None);
    let capped = DeviceBacklogList {
        devices: Vec::new(),
        devices_total: 3,
    };
    assert_eq!(
        device_list_caption(&capped).as_deref(),
        Some("Showing the top 0 of 3 devices.")
    );
}

#[test]
fn install_time_median_percentile_and_labels() {
    use crate::types::{InstallLatency, TimeToInstall};
    assert_eq!(median(&[1, 3, 9]), 3.0);
    assert_eq!(median(&[1, 3, 5, 9]), 4.0);
    assert_eq!(median(&[]), 0.0);
    assert_eq!(nearest_rank(&(1..=10).collect::<Vec<_>>(), 90), 9);
    assert_eq!(nearest_rank(&[4], 90), 4);
    assert_eq!(format_days(1.0), "1.0 day");
    assert_eq!(format_days(2.25), "2.3 days");
    assert_eq!(format_days(0.04), "0.0 days");

    let mut t = TimeToInstall::default();
    assert!(
        time_to_install_empty_reason(&t)
            .unwrap()
            .contains("Installed status")
    );
    t.installs_queried = true;
    assert!(time_to_install_empty_reason(&t).unwrap().contains("both"));
    t.overall = Some(InstallLatency {
        label: "All installs".into(),
        samples: 3,
        median_days: 1.0,
        p90_days: 2.0,
    });
    t.installed_records = 4;
    t.excluded_records = 1;
    assert_eq!(time_to_install_empty_reason(&t), None);
    assert_eq!(
        time_to_install_sample_note(&t),
        "3 installed records measured; 1 skipped (missing a time, or installed before first seen)."
    );
}

fn drill_device() -> crate::types::DeviceSummary {
    crate::types::DeviceSummary {
        device_id: 7,
        device_name: "srv07".into(),
        organization: "Contoso".into(),
        location: None,
        device_role: Some("Web Server".into()),
        os_name: Some("Windows Server 2022".into()),
        pending_count: 0,
        needs_reboot: true,
        reboot_reason: Some("Windows Update".into()),
        offline: false,
        rollup_scope: crate::types::RollupScope::Included,
        pending_by_severity: Default::default(),
        past_sla: 0,
        urgent_past_sla: 0,
        failed_installs: None,
        last_contact: Some("2026-06-26 14:31 UTC".into()),
        vulnerabilities: None,
    }
}

#[test]
fn the_vulnerability_line_reads_the_counts_or_nothing() {
    assert_eq!(vulnerability_label(&drill_device()), None);
    let scanned = crate::types::DeviceSummary {
        vulnerabilities: Some(crate::types::VulnCounts {
            critical: 1,
            high: 3,
            medium: 7,
            low: 0,
        }),
        ..drill_device()
    };
    assert_eq!(
        vulnerability_label(&scanned).as_deref(),
        Some("1 critical, 3 high, 7 medium, 0 low")
    );
}

/// The drill-down's fact list keeps its shape: an absent value is a dash, not a
/// missing line, and the two flags read as words.
#[test]
fn device_facts_keep_their_shape_when_values_are_missing() {
    let facts = device_facts(&drill_device());
    let labels: Vec<&str> = facts.iter().map(|(l, _)| *l).collect();
    assert_eq!(
        labels,
        [
            "Organization",
            "Location",
            "Device Role",
            "OS",
            "Status",
            "Last contact",
            "Needs reboot"
        ]
    );
    let value = |label: &str| {
        facts
            .iter()
            .find(|(l, _)| *l == label)
            .map(|(_, v)| v.clone())
            .unwrap()
    };
    assert_eq!(value("Location"), "—");
    assert_eq!(value("Status"), "Online");
    assert_eq!(value("Needs reboot"), "Yes \u{2014} Windows Update");
    assert_eq!(value("Last contact"), "2026-06-26 14:31 UTC");

    let offline = crate::types::DeviceSummary {
        offline: true,
        last_contact: None,
        reboot_reason: Some("  ".into()),
        ..drill_device()
    };
    let facts = device_facts(&offline);
    assert!(facts.contains(&("Status", "Offline".into())));
    assert!(facts.contains(&("Last contact", "—".into())));
    assert!(facts.contains(&("Needs reboot", "Yes".into())));

    let no_reboot = crate::types::DeviceSummary {
        needs_reboot: false,
        ..drill_device()
    };
    assert!(device_facts(&no_reboot).contains(&("Needs reboot", "No".into())));
}

/// An excluded device's counts are unknown, not zero — the drill-down says why
/// instead of showing them.
#[test]
fn only_an_excluded_device_carries_a_rollup_note() {
    use crate::types::RollupScope;
    assert_eq!(rollup_scope_note(RollupScope::Included), None);
    for scope in [RollupScope::Offline, RollupScope::NonPatchable] {
        let note = rollup_scope_note(scope).expect("an exclusion explains itself");
        assert!(note.starts_with("Excluded from compliance"), "{note}");
    }
    assert!(
        rollup_scope_note(RollupScope::Offline)
            .unwrap()
            .contains("rather than read as current")
    );
}

/// The drill-down says whether a counted device is Within SLA, and how far out it
/// is when not; an excluded device gets no verdict.
#[test]
fn within_sla_label_reads_yes_or_no_with_the_count() {
    use crate::types::RollupScope;
    let mut d = reboot_device(1, "srv", false);
    assert_eq!(within_sla_label(&d).as_deref(), Some("Yes"));
    d.past_sla = 3;
    assert_eq!(
        within_sla_label(&d).as_deref(),
        Some("No \u{2014} 3 pending past SLA")
    );
    d.rollup_scope = RollupScope::Offline;
    assert_eq!(within_sla_label(&d), None);
}

#[test]
fn failed_installs_are_unknown_unless_failed_was_queried() {
    assert_eq!(failed_installs_label(Some(0)), "0");
    assert_eq!(failed_installs_label(Some(3)), "3");
    assert!(failed_installs_label(None).contains("Failed status"));
}

/// A capped list says so; a complete one says nothing.
#[test]
fn a_capped_device_row_list_is_labelled_as_partial() {
    assert_eq!(device_rows_note(12, 12), None);
    assert_eq!(
        device_rows_note(1_000, 1_250),
        Some("Showing the first 1,000 of 1,250 rows — sorting applies to these.".into())
    );
}

/// The fleet line reads the two approval totals with thousands separators.
#[test]
fn the_approval_totals_line_names_both_halves_of_the_workflow() {
    assert_eq!(
        approval_totals_line(1_204, 3),
        "1,204 awaiting approval \u{00b7} 3 approved, not installed"
    );
}

/// "Stuck" means nothing without the threshold, and a capped list must say it is
/// capped — the wire copy carries only the oldest devices.
#[test]
fn the_stuck_approvals_caption_states_the_threshold_and_the_cap() {
    assert_eq!(stuck_approvals_caption(0, 0, 0, 30), None);
    let one = stuck_approvals_caption(1, 1, 1, 30).unwrap();
    assert!(one.starts_with("1 approved patch on 1 device still not installed more than 30 days"));
    assert!(!one.contains("Showing"), "nothing was capped: {one}");
    let capped = stuck_approvals_caption(200, 1_523, 4_100, 14).unwrap();
    assert!(
        capped.contains("4,100 approved patches on 1,523 devices"),
        "{capped}"
    );
    assert!(capped.contains("more than 14 days"), "{capped}");
    assert!(
        capped.contains("Showing the oldest 200 of 1,523"),
        "{capped}"
    );
}

/// The demo's product labels must agree with the backend's; these are the same
/// cases `rows::tests` pins, so a drift fails on both sides.
#[test]
fn product_names_strip_one_trailing_version_like_the_backend() {
    for (title, want) in [
        ("Google Chrome 141.0.7390.55", "Google Chrome"),
        ("OpenSSL 3.0.16-1ubuntu1", "OpenSSL"),
        ("Zoom Workplace (64-bit) v6.4.3", "Zoom Workplace (64-bit)"),
        ("OpenSSL 3.0.16 (libssl)", "OpenSSL 3.0.16 (libssl)"),
        ("Microsoft Office 2016", "Microsoft Office 2016"),
        ("1.2.3", "1.2.3"),
    ] {
        assert_eq!(strip_version_token(title), want, "{title:?}");
    }
    assert_eq!(
        product_display_name([
            ("Google Chrome 138", 5),
            ("Google Chrome 141.0.7390.55", 3),
            ("Google Chrome 141.0.7390.66", 4),
        ]),
        "Google Chrome"
    );
    assert_eq!(
        product_display_name([("Beta Tool 1.0", 2), ("alpha tool 2.0", 2)]),
        "alpha tool"
    );
}

/// An organization with no counted device is named under the table, never just
/// missing from it; a long list is capped and says how many it left out.
#[test]
fn uncounted_orgs_note_caps_and_pluralises() {
    assert_eq!(uncounted_orgs_note(&[]), None);
    assert_eq!(
        uncounted_orgs_note(&["Acme".into()]).as_deref(),
        Some("Acme has no online, patchable device in scope, so it is not in the table.")
    );
    assert_eq!(
        uncounted_orgs_note(&["Acme".into(), "Globex".into()]).as_deref(),
        Some(
            "2 organizations have no online, patchable device in scope, so they are not in \
             the table: Acme, Globex."
        )
    );
    let many: Vec<String> = (1..=14).map(|i| format!("Org {i}")).collect();
    let note = uncounted_orgs_note(&many).unwrap();
    assert!(note.starts_with("14 organizations"), "{note}");
    assert!(note.ends_with("Org 10, and 4 more."), "{note}");
}

/// Runs of the newest run's scope computed under a different method are counted and
/// left out of the trend; other scopes are not counted at all.
#[test]
fn other_method_runs_are_counted_and_left_out() {
    let at = |at: &str, method: u32, scope: &str| RunRecord {
        at: at.into(),
        method,
        scope_key: scope.into(),
        devices_in_scope: 10,
        devices_within_sla: (method > 0).then_some(9),
        ..RunRecord::default()
    };
    let history = [
        at("1", 0, ""),
        at("2", 0, ""),
        at("3", 0, "org=2"),
        at("4", 1, ""),
        at("5", 1, ""),
    ];
    assert_eq!(other_method_runs(&history), 2);
    let series = trend_series(&history, 60);
    assert_eq!(
        series.iter().map(|r| r.at.as_str()).collect::<Vec<_>>(),
        ["4", "5"],
        "only the newest method's runs chart"
    );
    assert_eq!(series[0].within_sla_pct(), Some(90.0));
    assert_eq!(other_method_note(0), None);
    assert_eq!(
        other_method_note(1).as_deref(),
        Some(
            "1 earlier run of this scope used a different calculation method and is left out of these trends."
        )
    );
    assert!(other_method_note(2).unwrap().starts_with("2 earlier runs"));

    // A run's method follows its data, so it can be lower than the run before it.
    // Those earlier runs are left out and counted just the same.
    let dipped = [at("1", 2, ""), at("2", 2, ""), at("3", 1, "")];
    assert_eq!(other_method_runs(&dipped), 2);
    assert_eq!(
        trend_series(&dipped, 60)
            .iter()
            .map(|r| r.at.as_str())
            .collect::<Vec<_>>(),
        ["3"]
    );
}

/// The first-seen line says what the time is, since when this app has recorded it,
/// and how many records it dated; with no family in the result it says nothing.
#[test]
fn the_first_seen_note_states_the_record_and_how_much_it_dated() {
    use crate::types::FirstSeenTracking;
    assert_eq!(first_seen_note(&FirstSeenTracking::default()), None);
    let mut t = FirstSeenTracking {
        since: Some("2026-05-18 09:00 UTC".into()),
        since_ts: Some(1_779_094_800),
        pending_records: 37,
        from_app_record: 0,
    };
    let none = first_seen_note(&t).unwrap();
    assert!(none.contains("record began 2026-05-18 09:00 UTC"), "{none}");
    assert!(
        none.ends_with("every pending record here is dated by NinjaOne's time."),
        "{none}"
    );
    t.from_app_record = 12;
    let some = first_seen_note(&t).unwrap();
    assert!(
        some.contains("12 of 37 pending records are dated by this app's record"),
        "{some}"
    );
}

// --- Compliance wording: held to the backend's own strings -----------------------

/// The IPC fixture: the backend's `query_patches` summary and its `wording` section.
fn backend_fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../tests/backend-ipc.json")).expect("fixture")
}

/// Every sentence the Compliance tab mirrors from the backend reads exactly as the
/// backend writes it for the same result — the headline figures, the definitions,
/// the first-seen line, the missing-organizations note, the SLA policy, the scope
/// note, the two device-list notes and the legend. The crates share no code; this
/// is what stops the tab and the exports from describing one figure two ways.
#[test]
fn the_wording_matches_the_backend() {
    use crate::types::QueryResult;
    let fixture = backend_fixture();
    let wording = &fixture["wording"];
    let r: QueryResult =
        serde_json::from_value(fixture["commands"]["query_patches"].clone()).expect("summary");

    let kpis = compliance_kpis(
        &r.compliance_total,
        r.devices_offline,
        r.devices_unpatchable,
    );
    let backend = wording["headline"].as_array().expect("headline");
    assert_eq!(kpis.len(), backend.len());
    for (k, b) in kpis.iter().zip(backend) {
        assert_eq!(k.label, b["label"], "label");
        assert_eq!(k.value, b["value"], "{} value", k.label);
        assert_eq!(k.detail, b["detail"], "{} detail", k.label);
        assert_eq!(k.definition, b["definition"], "{} definition", k.label);
    }

    for (key, mirror) in [
        ("rebootColumnNotes", &REBOOT_COLUMN_NOTES[..]),
        ("cveColumnNotes", &CVE_COLUMN_NOTES[..]),
        ("vulnerabilityCountsNote", &[VULNERABILITY_COUNTS_NOTE][..]),
    ] {
        let backend = wording[key].as_array().expect(key);
        assert_eq!(mirror.len(), backend.len(), "{key}");
        for ((term, meaning), b) in mirror.iter().zip(backend) {
            assert_eq!(*term, b[0], "term");
            assert_eq!(*meaning, b[1], "{term}");
        }
    }

    let notes = calculation_notes(&r.sla_policy, r.patch_families, &r.first_seen);
    let backend = wording["calculationNotes"].as_array().expect("notes");
    assert_eq!(notes.len(), backend.len());
    for ((term, meaning), b) in notes.iter().zip(backend) {
        assert_eq!(*term, b[0], "term");
        assert_eq!(*meaning, b[1], "{term}");
    }

    assert_eq!(
        first_seen_note(&r.first_seen).as_deref(),
        wording["firstSeenNote"].as_str()
    );
    assert_eq!(
        uncounted_orgs_note(&r.uncounted_orgs).as_deref(),
        wording["uncountedOrgsNote"].as_str()
    );
    assert_eq!(sla_policy_summary(&r.sla_policy), wording["slaPolicy"]);
    assert_eq!(
        compliance_scope_note(r.devices_offline, r.devices_unpatchable, r.patch_families),
        wording["scopeNote"]
    );
    assert_eq!(WORST_DEVICES_NOTE, wording["worstDevicesNote"]);
    assert_eq!(OFFLINE_BACKLOG_NOTE, wording["offlineBacklogNote"]);
    let bands: Vec<&str> = PCT_BANDS.iter().map(|(_, label, _)| *label).collect();
    assert_eq!(serde_json::json!(bands), wording["pctBands"]);
}

/// The hand-spelled headers match the backend's `rows::TableColumn` spellings —
/// the workbook's and the report's — column for column. The in-app first seen →
/// installed table drops the "Days" its cells carry themselves.
#[test]
fn headers_match_the_backend_columns() {
    let fixture = backend_fixture();
    let columns = &fixture["wording"]["columns"];
    let labels =
        |cols: &[HelpedColumn]| cols.iter().map(|(l, _)| l.to_string()).collect::<Vec<_>>();
    let backend = |key: &str| -> Vec<String> {
        columns[key]
            .as_array()
            .unwrap_or_else(|| panic!("columns.{key}"))
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(labels(&COMPLIANCE_ORG_HEADERS), backend("compliance"));
    assert_eq!(labels(&COMPLIANCE_OS_HEADERS), backend("byOs"));
    assert_eq!(labels(&WORST_HEADERS), backend("worst"));
    assert_eq!(labels(&OFFLINE_HEADERS), backend("offline"));
    assert_eq!(labels(&STUCK_HEADERS), backend("stuck"));
    let without_days: Vec<String> = backend("timeToInstall")
        .into_iter()
        .map(|h| h.replace(" (Days)", "").replace(" Days)", ")"))
        .collect();
    assert_eq!(labels(&TIME_TO_INSTALL_HEADERS), without_days);
}

/// Every header that measures something carries a definition.
#[test]
fn every_header_is_defined_or_an_identity_column() {
    for table in [
        &COMPLIANCE_ORG_HEADERS[..],
        &COMPLIANCE_OS_HEADERS[..],
        &WORST_HEADERS[..],
        &OFFLINE_HEADERS[..],
        &STUCK_HEADERS[..],
        &TIME_TO_INSTALL_HEADERS[..],
        &TREND_ORG_HEADERS[..],
        &DEVICE_HEALTH_LABELS[..],
    ] {
        for (label, help) in table {
            assert_eq!(
                help.is_empty(),
                IDENTITY_COLUMNS.contains(label),
                "{label}: a measure needs a definition; an identity column needs none"
            );
        }
    }
}

/// The headline never calls an empty scope compliant, and states both exclusions.
#[test]
fn the_kpis_never_call_an_empty_fleet_compliant() {
    use crate::types::ComplianceBucket;
    let empty = ComplianceBucket {
        within_sla_pct: 100.0,
        fully_patched_pct: 100.0,
        ..ComplianceBucket::default()
    };
    let k = compliance_kpis(&empty, 0, 0);
    assert_eq!(k[0].value, "\u{2014}");
    assert_eq!(k[0].detail, "no counted devices");
    assert_eq!(k[3].detail, "none");
    let fleet = ComplianceBucket {
        devices_total: 1_200,
        devices_within_sla: 1_050,
        within_sla_pct: 87.5,
        devices_fully_patched: 600,
        fully_patched_pct: 50.0,
        urgent_pending: 3_400,
        urgent_past_sla: 0,
        ..ComplianceBucket::default()
    };
    let k = compliance_kpis(&fleet, 4, 3);
    assert_eq!(
        (k[0].value.as_str(), k[0].detail.as_str()),
        ("87.5%", "1,050 of 1,200 devices")
    );
    assert_eq!(k[1].value, "50.0%");
    assert_eq!(
        (k[2].value.as_str(), k[2].detail.as_str()),
        ("3,400", "none past SLA")
    );
    assert_eq!(
        (k[3].value.as_str(), k[3].detail.as_str()),
        ("7", "4 offline, 3 non-patchable")
    );
}

/// The legend's bands are the bar colours' bands, best first, and each has CSS.
#[test]
fn the_within_sla_bands_match_their_colours() {
    assert_eq!(pct_band_class(99.9), "bar-good");
    assert_eq!(pct_band_class(95.0), "bar-good");
    assert_eq!(pct_band_class(94.9), "bar-warn");
    assert_eq!(pct_band_class(80.0), "bar-warn");
    assert_eq!(pct_band_class(0.0), "bar-bad");
    let css = include_str!("../../../styles.css");
    for (_, _, class) in PCT_BANDS {
        for selector in [
            format!(".pct-bar__fill.{class}"),
            format!(".chart-swatch.{class}"),
            format!(".kpi-value.{class}"),
        ] {
            assert!(css.contains(&selector), "styles.css lacks {selector}");
        }
    }
}

/// The card waits for the saved settings (the form starts empty), stays out of the
/// web demo and of a signed-in session, and otherwise names the missing step.
#[test]
fn onboarding_names_the_missing_step_once_settings_have_loaded() {
    assert_eq!(
        onboarding(false, false, true, false, false),
        None,
        "settings not loaded yet"
    );
    assert_eq!(
        onboarding(false, true, false, true, false),
        None,
        "the sign-in check has not answered: signed out is not known yet"
    );
    assert_eq!(onboarding(true, true, true, false, false), None, "web demo");
    assert_eq!(onboarding(false, true, true, true, true), None, "signed in");
    assert_eq!(
        onboarding(false, true, true, false, true),
        None,
        "signed in"
    );
    assert_eq!(
        onboarding(false, true, true, false, false),
        Some(Onboarding::Connect)
    );
    assert_eq!(
        onboarding(false, true, true, true, false),
        Some(Onboarding::SignIn)
    );
}

/// A page that failed to load is not a failed query.
#[test]
fn error_banner_tells_a_failed_page_from_a_failed_query() {
    let failed = query_error_banner("boom", None, false, false);
    assert_eq!(failed.text, "Last query failed: boom");
    assert!(failed.retry && failed.details.is_none() && !failed.sign_in);
    assert!(
        query_error_banner("boom", None, true, false)
            .text
            .contains("previous run")
    );
    let paging = query_error_banner("boom", None, true, true);
    assert!(!paging.text.contains("query failed"), "{}", paging.text);
    assert!(paging.text.ends_with("boom"));
    assert!(
        !paging.retry,
        "the query worked; re-running it is not the fix"
    );
    // A cause left over from an earlier failed query is not this page's.
    assert_eq!(
        query_error_banner("boom", Some(crate::types::ERR_SERVER), true, true),
        paging
    );
}

/// Only the operator's own Cancel is "not a failure"; every other code, and none,
/// still gets the banner.
#[test]
fn only_a_cancelled_query_is_not_an_error() {
    assert!(query_was_cancelled(Some(crate::types::ERR_CANCELLED)));
    assert!(!query_was_cancelled(None));
    assert!(!query_was_cancelled(Some(crate::types::ERR_SERVER)));
    // The wire value the backend's `error::ERR_CANCELLED` sends.
    assert_eq!(crate::types::ERR_CANCELLED, "cancelled");
}

/// A failure the backend put down to a cause leads with what to do about it, keeps
/// the raw message for Details, and says when the rows on screen are older. One it
/// could not is quoted as before: its own message is the explanation.
#[test]
fn a_failed_query_leads_with_its_cause_and_keeps_the_message_for_details() {
    let raw = "GET https://app.ninjarmm.com/api/v2/queries/software-patches failed (502 Bad Gateway): upstream connect error";
    let first = query_error_banner(raw, Some(crate::types::ERR_SERVER), false, false);
    assert_eq!(
        first.text,
        "NinjaOne had trouble answering — this is usually temporary."
    );
    assert_eq!(first.details.as_deref(), Some(raw));
    assert!(first.retry && !first.sign_in);
    // Signing in again is what a refused request may need, so the banner offers it.
    let refused = query_error_banner(raw, Some(crate::types::ERR_ACCESS), false, false);
    assert!(refused.sign_in && refused.retry);

    let stale = query_error_banner(raw, Some(crate::types::ERR_NETWORK), true, false);
    assert!(stale.text.starts_with("Couldn't reach NinjaOne"));
    assert!(
        stale
            .text
            .ends_with("The results below are from the previous run.")
    );
    assert!(!stale.text.contains("https://"), "{}", stale.text);

    assert_eq!(failure_cause(None), None);
    assert_eq!(failure_cause(Some("somethingNewer")), None);
    let unknown = query_error_banner("no such filter", Some("somethingNewer"), false, false);
    assert_eq!(unknown.text, "Last query failed: no such filter");
}

fn query(statuses: &[&str]) -> PatchQueryArgs {
    PatchQueryArgs {
        filter: FilterParams::default(),
        patch_type: "ALL".into(),
        statuses: statuses.iter().map(|s| s.to_string()).collect(),
        install_after_days: Some(30),
    }
}

/// "Filters changed" compares what the queries do: nothing run yet is never a
/// change, tick order is not one, and the install window counts only while an
/// install status is picked.
#[test]
fn filters_changed_compares_the_query_not_the_clicks() {
    let applied = query(&["PENDING", "FAILED"]);
    assert!(!filters_changed(None, &applied), "nothing on screen yet");
    assert!(!filters_changed(Some(&applied), &applied));
    assert!(
        !filters_changed(Some(&applied), &query(&["FAILED", "PENDING"])),
        "re-ticking reorders the statuses"
    );
    assert!(filters_changed(Some(&applied), &query(&["PENDING"])));

    let mut severity = applied.clone();
    severity.filter.severities = vec!["CRITICAL".into()];
    assert!(filters_changed(Some(&applied), &severity));

    // The window bounds the install-history pull only.
    let pending = query(&["PENDING"]);
    let mut wider = pending.clone();
    wider.install_after_days = Some(90);
    assert!(
        !filters_changed(Some(&pending), &wider),
        "no install status"
    );
    let mut failed_wider = applied.clone();
    failed_wider.install_after_days = Some(90);
    assert!(filters_changed(Some(&applied), &failed_wider));
    // An absolute range replaces the lookback.
    let mut ranged = applied.clone();
    ranged.filter.installed_after = Some(1_700_000_000);
    let mut ranged_wider = ranged.clone();
    ranged_wider.install_after_days = Some(90);
    assert!(!filters_changed(Some(&ranged), &ranged_wider));
}

#[test]
fn statuses_read_in_title_case_and_keep_their_values() {
    assert_eq!(status_label("PENDING"), "Pending");
    assert_eq!(status_label("FAILED"), "Failed");
    assert_eq!(status_label("SOMETHING"), "SOMETHING");
    assert!(
        STATUS_CHOICES
            .iter()
            .all(|c| c.value == c.value.to_uppercase())
    );
}

#[test]
fn a_count_agrees_with_its_noun() {
    assert_eq!(count_of(1, "patch", "patches"), "1 patch");
    assert_eq!(count_of(0, "patch", "patches"), "0 patches");
    assert_eq!(count_of(1_200, "device", "devices"), "1,200 devices");
    assert_eq!(group_count_label(true, 1, 1), "1 patch");
    assert_eq!(group_count_label(false, 5, 1), "1 device");
}

/// Patches counts its rows; Failures and Needs Reboot only what is there (a
/// pending-only query never looked for failures); Jobs what is in flight; the
/// reports none.
#[test]
fn tab_badges_count_what_is_waiting_on_the_tab() {
    let c = SummaryCounts {
        rows_total: 1_250,
        devices_total: 40,
        failures: 0,
        failing_devices: 0,
        orgs: 3,
        devices_counted: 38,
        reboot: 5,
    };
    assert_eq!(
        tab_badge(Tab::Patches, Some(&c), 0).as_deref(),
        Some("1,250")
    );
    assert_eq!(tab_badge(Tab::Failures, Some(&c), 0), None);
    assert_eq!(tab_badge(Tab::Reboot, Some(&c), 0).as_deref(), Some("5"));
    assert_eq!(tab_badge(Tab::Compliance, Some(&c), 0), None);
    assert_eq!(tab_badge(Tab::Trend, Some(&c), 0), None);
    assert_eq!(tab_badge(Tab::Jobs, None, 0), None);
    assert_eq!(tab_badge(Tab::Jobs, None, 2).as_deref(), Some("2"));
    assert_eq!(tab_badge(Tab::Patches, None, 2), None, "no result yet");
}

#[test]
fn the_tab_and_view_mode_are_remembered_and_read_back() {
    for tab in TAB_ORDER {
        assert_eq!(tab_from_pref(Some(tab_id(tab))), tab);
    }
    assert_eq!(tab_from_pref(None), Tab::Patches);
    assert_eq!(tab_from_pref(Some("nonsense")), Tab::Patches);
    for mode in [
        None,
        Some(GroupBy::Device),
        Some(GroupBy::Patch),
        Some(GroupBy::Product),
    ] {
        assert_eq!(group_by_from_pref(Some(&group_by_pref(mode))), mode);
    }
    assert_eq!(group_by_from_pref(None), None);
    assert_eq!(group_by_from_pref(Some("nonsense")), None);
}

fn job_in(id: u64, state: JobState) -> JobReport {
    JobReport {
        id,
        state,
        ..failed_job(1, 1, 7, &["KB1"])
    }
}

/// A batch is announced once every job has settled — never while one is still
/// polled as Unknown — with a tally of how they ended, and only once.
#[test]
fn a_watched_batch_is_announced_once_all_its_jobs_settle() {
    let batch = WatchedBatch {
        job_ids: vec![1, 2, 3],
        label: "Apply selected OS patches".into(),
        dry_run: false,
    };
    let mut watched = vec![batch.clone()];
    let mut jobs = vec![
        job_in(1, JobState::Completed),
        job_in(2, JobState::Running),
        job_in(3, JobState::Unknown("502".into())),
    ];
    assert!(take_finished_batches(&mut watched, &jobs).is_empty());
    assert_eq!(watched.len(), 1);

    jobs[1].state = JobState::Failed("exit 1".into());
    assert!(
        take_finished_batches(&mut watched, &jobs).is_empty(),
        "Unknown is still being polled"
    );
    jobs[2].state = JobState::Completed;
    assert_eq!(
        take_finished_batches(&mut watched, &jobs),
        vec![FinishedBatch {
            message: "Apply selected OS patches finished: 2 completed, 1 failed.".into(),
            failed: true,
        }]
    );
    assert!(watched.is_empty());
    assert!(
        take_finished_batches(&mut watched, &jobs).is_empty(),
        "only once"
    );

    let mut dry = vec![WatchedBatch {
        dry_run: true,
        ..batch.clone()
    }];
    let done = take_finished_batches(&mut dry, &jobs);
    assert!(
        done[0]
            .message
            .starts_with("Dry run of Apply selected OS patches finished")
    );

    // Only a batch that worked is announced as one.
    let ends = |states: [JobState; 3]| {
        let jobs: Vec<JobReport> = (1..).zip(states).map(|(id, s)| job_in(id, s)).collect();
        take_finished_batches(&mut vec![batch.clone()], &jobs)[0].failed
    };
    let skipped = || JobState::Skipped("offline".into());
    assert!(!ends([
        JobState::Completed,
        JobState::Completed,
        JobState::Completed
    ]));
    assert!(!ends([JobState::Completed, skipped(), skipped()]));
    assert!(ends([
        JobState::Completed,
        JobState::Completed,
        JobState::TimedOut
    ]));
    assert!(ends([skipped(), skipped(), skipped()]), "nothing ran");

    // Every job cleared from the list: dropped without a word.
    let mut gone = vec![batch];
    assert!(take_finished_batches(&mut gone, &[]).is_empty());
    assert!(gone.is_empty());
}

#[test]
fn a_reboot_reason_of_only_whitespace_is_missing() {
    assert!(reboot_reason_missing(""));
    assert!(reboot_reason_missing("  \t"));
    assert!(!reboot_reason_missing("July patch cycle"));
}

/// The Options button names the choice that decides whether a script runs for
/// real, and warns while it would.
#[test]
fn the_options_label_names_what_the_next_dispatch_will_do() {
    assert_eq!(
        options_label(true, true, false, false),
        ("Options: Dry run ▾".to_string(), false)
    );
    assert_eq!(
        options_label(true, false, false, false),
        ("Options: Live ▾".to_string(), true)
    );
    assert_eq!(
        options_label(true, true, true, true).0,
        "Options: Dry run · window override · offline included ▾"
    );
    assert_eq!(
        options_label(false, true, false, false),
        ("Options ▾".to_string(), false)
    );
    assert_eq!(
        options_label(false, false, true, false).0,
        "Options: window override ▾"
    );
}

#[test]
fn the_apply_selected_count_names_distinct_patches_per_family() {
    let os = BTreeMap::from([
        (1, vec!["KB1".to_string(), "KB2".to_string()]),
        (2, vec!["KB1".to_string()]),
    ]);
    let sw = BTreeMap::from([(2, vec!["7-Zip".to_string()])]);
    assert_eq!(
        remediation_short(&os, &sw).as_deref(),
        Some("OS 2 · Software 1")
    );
    assert_eq!(
        remediation_short(&os, &BTreeMap::new()).as_deref(),
        Some("OS 2")
    );
    assert_eq!(remediation_short(&BTreeMap::new(), &BTreeMap::new()), None);
}

/// Every tab that shows the query's output says which filters reach it; the fleet
/// tabs name the patch filters they ignore, and Compliance its one exception.
#[test]
fn each_query_tab_states_its_scope() {
    for tab in [Tab::Patches, Tab::Failures, Tab::Compliance, Tab::Reboot] {
        assert!(tab_scope(tab).is_some(), "{tab:?}");
    }
    assert_eq!(tab_scope(Tab::Jobs), None);
    assert_eq!(tab_scope(Tab::Trend), None);
    for tab in [Tab::Compliance, Tab::Reboot] {
        assert!(tab_scope(tab).unwrap().contains("ignored here"), "{tab:?}");
    }
    assert!(
        tab_scope(Tab::Compliance)
            .unwrap()
            .contains("First seen → installed")
    );
}

/// A window listener outlives the component that added it unless its handle is
/// removed: `WindowListenerHandle` has no `Drop`. The CVE search dropped its handle,
/// so after leaving the Patches tab every Escape ran the listener against disposed
/// signals and panicked, once per earlier visit. Every listener is bound and removed
/// in `on_cleanup`, except in a component mounted once for the app's lifetime.
#[test]
fn every_window_listener_is_removed_or_lives_as_long_as_the_app() {
    // (file under src/app, bare listeners allowed, why)
    const APP_LIFETIME: [(&str, usize, &str); 5] = [
        (
            "tables/device.rs",
            1,
            "DeviceDetailModal is mounted once in App",
        ),
        ("actions.rs", 1, "ConfirmActionModal is mounted once in App"),
        (
            "shortcuts.rs",
            1,
            "the shortcut handler is mounted once in App",
        ),
        ("help_tip.rs", 8, "HelpTip is mounted once in App"),
        ("update.rs", 1, "UpdateSplash is mounted once in App"),
    ];
    fn visit(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read src/app").flatten() {
            let path = entry.path();
            if path.is_dir() {
                visit(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("tests.rs") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app");
    let mut files = Vec::new();
    visit(&root, &mut files);
    let mut problems = Vec::new();
    for path in files {
        let body = std::fs::read_to_string(&path).expect("read source");
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let mut bare = 0;
        for line in body
            .lines()
            .filter(|l| l.contains("window_event_listener("))
        {
            let before = line
                .split("window_event_listener(")
                .next()
                .unwrap_or("")
                .trim();
            match before
                .strip_prefix("let ")
                .and_then(|b| b.strip_suffix('='))
            {
                Some(name) if body.contains(&format!("{}.remove()", name.trim())) => {}
                Some(name) => problems.push(format!("{rel}: `{}` is never removed", name.trim())),
                None => bare += 1,
            }
        }
        let allowed = APP_LIFETIME
            .iter()
            .find(|(file, _, _)| *file == rel)
            .map_or(0, |(_, n, _)| *n);
        if bare > allowed {
            problems.push(format!(
                "{rel}: {bare} unbound window listener(s); bind the handle and remove it in on_cleanup"
            ));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// Reset is offered only when the controls have moved off the starting query.
#[test]
fn reset_is_offered_only_off_the_starting_query() {
    assert!(filters_at_default(&query(&["PENDING"])));
    assert!(!filters_at_default(&query(&["PENDING", "FAILED"])));
    let mut scoped = query(&["PENDING"]);
    scoped.filter.organization_ids = vec![7];
    assert!(!filters_at_default(&scoped));
    let mut typed = query(&["PENDING"]);
    typed.patch_type = "OS".into();
    assert!(!filters_at_default(&typed));
    let mut window = query(&["PENDING"]);
    window.install_after_days = Some(90);
    assert!(
        filters_at_default(&window),
        "the install window is not reset"
    );
}

#[test]
fn first_seen_range_only_refuses_a_reversed_one() {
    assert_eq!(date_order_problem("", "2026-03-01"), None);
    assert_eq!(date_order_problem("2026-03-01", ""), None);
    assert_eq!(date_order_problem("2026-03-01", "2026-03-01"), None);
    assert!(date_order_problem("2026-03-02", "2026-03-01").is_some());
}

#[test]
fn a_preset_name_is_taken_on_an_exact_trimmed_match() {
    let names = ["Servers", "Tier 1"];
    assert!(preset_name_taken(" Servers ", names.iter().copied()));
    assert!(!preset_name_taken("servers", names.iter().copied()));
    assert!(!preset_name_taken("  ", names.iter().copied()));
}

#[test]
fn data_age_reads_the_backend_stamp_against_the_clock() {
    // 2026-03-01 12:00 UTC, in minutes since the epoch.
    let at = date_to_epoch("2026-03-01").unwrap() / 60 + 12 * 60;
    let stamp = "2026-03-01 12:00 UTC";
    assert_eq!(data_age_label(stamp, at).as_deref(), Some("just now"));
    assert_eq!(
        data_age_label(stamp, at + 12).as_deref(),
        Some("12 min ago")
    );
    assert_eq!(data_age_label(stamp, at + 185).as_deref(), Some("3 h ago"));
    assert_eq!(
        data_age_label(stamp, at + 2 * 1440 + 5).as_deref(),
        Some("2 days ago")
    );
    assert_eq!(
        data_age_label(stamp, at - 3),
        None,
        "a clock behind the data"
    );
    assert_eq!(data_age_label("yesterday", at), None);
}

/// The date columns show the day of the backend's `yyyy-mm-dd hh:mm UTC` stamp and
/// leave anything else exactly as it came.
#[test]
fn a_date_cell_shows_the_day_of_a_timestamp() {
    assert_eq!(date_part("2026-05-17 12:00 UTC"), "2026-05-17");
    assert_eq!(date_part("2026-05-17"), "2026-05-17", "already a day");
    assert_eq!(date_part(""), "");
    assert_eq!(date_part("(undated)"), "(undated)");
    assert_eq!(date_part("2026-05-17T12:00"), "2026-05-17T12:00");
    // Not cut on a byte that is not a character boundary.
    assert_eq!(
        date_part("überfällig seit gestern"),
        "überfällig seit gestern"
    );
}

#[test]
fn instance_url_hint_catches_only_the_plain_mistakes() {
    assert!(instance_url_hint("  ").is_some());
    assert!(instance_url_hint("app.ninjarmm.com").is_some());
    assert!(instance_url_hint("http://app.ninjarmm.com").is_some());
    assert_eq!(instance_url_hint("https://app.ninjarmm.com"), None);
    assert_eq!(instance_url_hint("http://127.0.0.1:8443"), None);
}
