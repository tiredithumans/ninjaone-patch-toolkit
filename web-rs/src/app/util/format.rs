//! Display formatting: counts, labels, durations, the summary line, the
//! compliance scope note, percentages, CSS-class pickers and the aged badge.

use crate::types::{ActionKind, FailureGroup, JobReport, PatchFamilies, RebootChoice, RunRecord};

use super::super::Tab;

/// Formats a count with thousands separators (e.g. `12300` → `12,300`).
pub(crate) fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn tab_class(active: Tab, this: Tab) -> &'static str {
    if active == this { "tab tab-on" } else { "tab" }
}

/// The results tabs in on-screen order — what the arrow keys walk.
pub(crate) const TAB_ORDER: [Tab; 6] = [
    Tab::Patches,
    Tab::Failures,
    Tab::Compliance,
    Tab::Reboot,
    Tab::Trend,
    Tab::Jobs,
];

/// The tab a key press on the tab list moves to, per the WAI-ARIA tabs pattern:
/// Left/Right step and wrap, Home/End jump to either end. `None` for any other key,
/// so the caller leaves it (Tab, Enter, …) to the browser.
pub(crate) fn tab_after_key(current: Tab, key: &str) -> Option<Tab> {
    let i = TAB_ORDER.iter().position(|t| *t == current).unwrap_or(0);
    let n = TAB_ORDER.len();
    match key {
        "ArrowRight" => Some(TAB_ORDER[(i + 1) % n]),
        "ArrowLeft" => Some(TAB_ORDER[(i + n - 1) % n]),
        "Home" => Some(TAB_ORDER[0]),
        "End" => Some(TAB_ORDER[n - 1]),
        _ => None,
    }
}

/// The day of a `yyyy-mm-dd hh:mm UTC` timestamp, for a cell too narrow for the
/// time of day; the caller keeps the whole value as the cell's tooltip. Anything
/// not shaped like one — a bare date, a blank, text — is returned as it is.
pub(crate) fn date_part(stamp: &str) -> &str {
    let bytes = stamp.as_bytes();
    let dated = bytes.len() > 10
        && bytes[10] == b' '
        && bytes[..10].iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        });
    if dated { &stamp[..10] } else { stamp }
}

/// The failures table's Devices cell: the devices the summary carries, as (id, name)
/// for a link to each. A name without an id is not a device to open.
pub(crate) fn failure_devices(f: &FailureGroup) -> Vec<(i64, String)> {
    let ids = f.device_ids.iter().copied();
    f.device_names
        .iter()
        .cloned()
        .zip(ids.chain(std::iter::repeat(super::ORPHAN_DEVICE_ID)))
        .map(|(name, id)| (id, name))
        .collect()
}

/// How many more devices the patch failed on than the cell lists: the backend caps
/// each group's list.
pub(crate) fn more_devices_note(f: &FailureGroup) -> Option<String> {
    match f.affected_devices.saturating_sub(f.device_names.len()) {
        0 => None,
        more => Some(format!(" … and {} more", group_thousands(more))),
    }
}

/// The accessible name of a chart: its title, then every labelled value it draws.
/// An `<svg role="img">` without one is announced as a bare "image", which is all a
/// screen-reader user got for the three dashboard charts.
pub(crate) fn chart_label(title: &str, items: &[(String, String)]) -> String {
    if items.is_empty() {
        return format!("{title}: no data");
    }
    let parts: Vec<String> = items.iter().map(|(k, v)| format!("{k} {v}")).collect();
    format!("{title}: {}", parts.join(", "))
}

/// The column headers of the table inside an open group, after its select column. The
/// first two depend on the grouping: a device's members are patches, a patch's (or a
/// product's) are the devices missing it.
pub(crate) fn group_member_headers(by_device: bool) -> [&'static str; 4] {
    let [first, second] = if by_device {
        ["KB", "Patch"]
    } else {
        ["Device", "Organization"]
    };
    [first, second, "Severity", "Status"]
}

/// The count shown on a group header, which counts the *other* axis from the one
/// the rows are grouped by: a by-device group is summarised by how many patches it
/// holds, a by-patch group by how many devices it spans.
///
/// Extracted because the two are trivially invertible and the inverted form still
/// renders a plausible-looking number — the kind of mistake only an assertion
/// catches.
pub(crate) fn group_count_label(by_device: bool, rows: usize, devices: usize) -> String {
    if by_device {
        count_of(rows, "patch", "patches")
    } else {
        count_of(devices, "device", "devices")
    }
}

/// `"1 patch"`, `"1,200 patches"`: a count with its noun agreeing. "1 patches" and
/// "device(s)" read as unfinished.
pub(crate) fn count_of(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", group_thousands(n), if n == 1 { one } else { many })
}

/// The count a results tab carries beside its name, or `None` for no badge.
///
/// Patches always counts its rows once there is a result; Failures and Needs
/// Reboot only when there is something there (a pending-only query never looked
/// for failures, so a "0" would claim more than it knows); Jobs counts what is
/// still in flight. Compliance and Trend are reports, not lists to work through.
pub(crate) fn tab_badge(
    tab: Tab,
    counts: Option<&SummaryCounts>,
    jobs_in_flight: usize,
) -> Option<String> {
    let nonzero = |n: usize| (n > 0).then(|| group_thousands(n));
    match tab {
        Tab::Patches => counts.map(|c| group_thousands(c.rows_total)),
        Tab::Failures => counts.and_then(|c| nonzero(c.failures)),
        Tab::Reboot => counts.and_then(|c| nonzero(c.reboot)),
        Tab::Jobs => nonzero(jobs_in_flight),
        Tab::Compliance | Tab::Trend => None,
    }
}

/// A stable, version-free name for a product group from its members' titles as
/// `(title, row count)`: each title loses one trailing version token and the most
/// common result wins, ties broken case-insensitively then bytewise.
///
/// A hand mirror of the backend's `rows::product_display_name`, for the browser
/// demo's grouping; `grouping_matches_the_backend_byte_for_byte` pins the two
/// against the backend's own output.
pub(crate) fn product_display_name<'a>(
    titles: impl IntoIterator<Item = (&'a str, usize)>,
) -> String {
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for (title, n) in titles {
        *counts.entry(strip_version_token(title)).or_default() += n;
    }
    counts
        .into_iter()
        .max_by(|(a, na), (b, nb)| na.cmp(nb).then_with(|| cmp_ci(b, a)).then_with(|| b.cmp(a)))
        .map(|(name, _)| name.to_string())
        .unwrap_or_default()
}

/// `title` without one trailing version token ("Google Chrome 141.0.7390.55" →
/// "Google Chrome"). A version token starts with a digit (after an optional `v`),
/// contains a `.`, and holds only ASCII alphanumerics and `.-_+`; a title that is
/// only a version is kept whole. Mirrors `rows::strip_version_token`.
pub(crate) fn strip_version_token(title: &str) -> &str {
    let title = title.trim();
    let Some((head, last)) = title.rsplit_once(char::is_whitespace) else {
        return title;
    };
    let body = last.strip_prefix(['v', 'V']).unwrap_or(last);
    let is_version = body.starts_with(|c: char| c.is_ascii_digit())
        && body.contains('.')
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'));
    let head = head.trim_end();
    if is_version && !head.is_empty() {
        head
    } else {
        title
    }
}

/// ASCII case-insensitive ordering, as the backend's `rows::cmp_ci`.
fn cmp_ci(a: &str, b: &str) -> std::cmp::Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

/// The fleet line above the stuck-approvals table: where the approval workflow
/// stands across the rollup population.
pub(crate) fn approval_totals_line(awaiting: usize, approved: usize) -> String {
    format!(
        "{} awaiting approval \u{00b7} {} approved, not installed",
        group_thousands(awaiting),
        group_thousands(approved)
    )
}

/// The stuck-approvals card's caption: what "stuck" means (the threshold is not
/// recoverable from the rows) and, when the IPC copy was capped, how many devices
/// are not listed. `None` when nothing is stuck, so the card can say that instead.
pub(crate) fn stuck_approvals_caption(
    shown: usize,
    devices_total: usize,
    patches: usize,
    after_days: i64,
) -> Option<String> {
    if devices_total == 0 {
        return None;
    }
    let plural = |n: usize, one: &'static str, many: &'static str| if n == 1 { one } else { many };
    let mut out = format!(
        "{} approved {} on {} {} still not installed more than {after_days} days after first seen \u{2014} usually a sign the agent is not applying patches.",
        group_thousands(patches),
        plural(patches, "patch", "patches"),
        group_thousands(devices_total),
        plural(devices_total, "device", "devices"),
    );
    if shown < devices_total {
        out.push_str(&format!(
            " Showing the oldest {} of {}; the workbook's Stuck Approvals sheet lists every one.",
            group_thousands(shown),
            group_thousands(devices_total)
        ));
    }
    Some(out)
}

/// The counts the tier-aware results summary needs — all already on `QueryResult`,
/// so the summary can describe whichever tab is active without extra backend data.
pub(crate) struct SummaryCounts {
    pub rows_total: usize,
    pub devices_total: usize,
    pub failures: usize,
    /// Distinct devices carrying at least one of those failures.
    pub failing_devices: usize,
    pub orgs: usize,
    /// Devices the compliance figures count (the fleet total's `devices_total`).
    pub devices_counted: usize,
    pub reboot: usize,
}

/// Builds the results-summary line for the active tab. The old shared line read
/// "{rows} patch rows …" across every tab, which is the Patches detail-row count —
/// misleading on Compliance/Reboot, whose scope is devices, not patch rows.
///
/// Counts only: the data's age is in the top bar ("Data as of …", with the
/// generation time in its Refresh tooltip). Ending this line with "generated …"
/// put a second timestamp a hand's width from the first.
pub(crate) fn summary_line(tab: Tab, c: &SummaryCounts) -> String {
    match tab {
        Tab::Patches => format!(
            "{} across {}",
            count_of(c.rows_total, "patch row", "patch rows"),
            count_of(c.devices_total, "device", "devices"),
        ),
        // Against the devices that actually failed, not the fleet. "12 failing
        // patches across 4,000 devices" put the fleet size where the reader expects
        // the blast radius, making a contained problem look fleet-wide.
        Tab::Failures => format!(
            "{} on {}",
            count_of(c.failures, "failing patch", "failing patches"),
            count_of(c.failing_devices, "device", "devices"),
        ),
        // Counted against in scope, so the line reconciles with the table under it
        // rather than putting a second, larger device count beside it.
        Tab::Compliance => format!(
            "{} \u{00b7} {} of {} counted",
            count_of(c.orgs, "organization", "organizations"),
            group_thousands(c.devices_counted),
            count_of(c.devices_total, "device", "devices"),
        ),
        Tab::Reboot => format!(
            "{} of {} {} reboot",
            group_thousands(c.reboot),
            count_of(c.devices_total, "device", "devices"),
            if c.reboot == 1 { "needs" } else { "need" },
        ),
        // Jobs describes dispatched actions, not the query result, so the query's
        // counts would be actively misleading here. Trend is the same: it reads the
        // run-history file, which spans many queries.
        Tab::Jobs => "Dispatched actions".to_string(),
        Tab::Trend => "Fleet health over time".to_string(),
    }
}

/// What a results tab shows and which filters reach it: the tab summary's tooltip.
/// It used to be a banner at the top of each tab, then a caption line; the tab
/// groups ("Filtered results", "Fleet health") and the patch filter bar — present
/// only where its filters act — now say most of it, and this says the rest.
///
/// `Type` is listed for the fleet tabs because it genuinely narrows them: only the
/// patch families the query fetched are in the rollups, so an OS-only query cannot
/// see a third-party backlog.
pub(crate) fn tab_scope(tab: Tab) -> Option<&'static str> {
    match tab {
        Tab::Patches => Some(
            "Every patch matching your device scope and all patch filters: device scope + Type, \
             Status, Severity, Search, First-seen and Installed-within are all applied.",
        ),
        Tab::Failures => Some(
            "Failed installs matching your device scope and all patch filters. Restricted to the \
             Failed status — tick Failed under Status and run the query to populate this tab.",
        ),
        Tab::Compliance => Some(
            "The pending backlog for the selected device scope: device scope (Org / Location / \
             Role / Group / OS Type / OS name) and patch Type. Status, Severity, Search, First-seen and \
             Installed-within are ignored here, except in First seen → installed.",
        ),
        Tab::Reboot => Some(
            "Devices in the selected device scope flagged for reboot: device scope and patch Type \
             (the pending count covers only the patch families this query fetched). Status, \
             Severity, Search, First-seen and Installed-within are ignored here.",
        ),
        Tab::Jobs | Tab::Trend => None,
    }
}

/// Short mode label for a dispatched job. A dry run applies — and reboots —
/// nothing, so it wins over the reboot indication.
///
/// The restart clause says what the job was sent, not what any install might do:
/// it read "Live + reboot" for every live install because `can_reboot()` is true
/// for every mutating kind, so a script told `rebootBehavior=Never` looked like it
/// had restarted the device. A native apply restarts per NinjaOne's own policy,
/// which the toolkit neither sets nor sees.
pub(crate) fn job_mode_label(job: &JobReport) -> &'static str {
    if job.dry_run {
        return "Dry run";
    }
    match job.kind {
        ActionKind::Reboot => "Live + reboot",
        kind if kind.exceeds_selection() => "Live (may reboot)",
        kind if kind.runs_a_script()
            && job
                .request
                .as_ref()
                .is_some_and(|r| r.reboot == RebootChoice::Auto) =>
        {
            "Live + restart if pending"
        }
        _ => "Live",
    }
}

/// Renders an elapsed-seconds count as `1m 20s` / `45s`, or blank while running.
pub(crate) fn format_duration(seconds: Option<i64>) -> String {
    match seconds {
        None => String::new(),
        Some(s) if s < 60 => format!("{s}s"),
        Some(s) => format!("{}m {}s", s / 60, s % 60),
    }
}

/// One sentence stating exactly which devices and which patches the compliance
/// numbers describe.
///
/// Mirrors `src-tauri/src/rows.rs::compliance_scope_note`, which the workbook and the
/// HTML report print — the two crates share no code, so the wording lives twice and
/// the tests on both sides pin it. Two things are invisible in a bare percentage and
/// both change what it means: offline devices are excluded from the rollups entirely,
/// and only the patch families the query fetched are in them.
pub(crate) fn compliance_scope_note(
    devices_offline: usize,
    devices_unpatchable: usize,
    families: PatchFamilies,
) -> String {
    let excluded = excluded_clause(devices_offline, devices_unpatchable);
    let families = if families.is_complete() {
        String::new()
    } else {
        format!(", and counts {}", families.label())
    };
    format!("Compliance covers online Windows, macOS and Linux devices only{excluded}{families}.")
}

/// Mirrors `rows::excluded_clause`: the parenthetical naming the devices the rollups
/// left out, so `devices_total − offline − non-patchable` reconciles with the table.
fn excluded_clause(offline: usize, unpatchable: usize) -> String {
    let devices = |n: usize| if n == 1 { "device" } else { "devices" };
    match (offline, unpatchable) {
        (0, 0) => String::new(),
        (n, 0) => format!(" ({n} offline {} excluded)", devices(n)),
        (0, m) => format!(" ({m} non-patchable {} excluded)", devices(m)),
        (n, m) => format!(
            " ({n} offline and {m} non-patchable {} excluded)",
            devices(n + m)
        ),
    }
}

/// A percentage at one decimal **without ever rounding up to 100%**: `87.5%`,
/// `99.9%`, `100.0%`.
///
/// Mirrors `src-tauri/src/rows/table.rs::format_pct`; the two crates share no code,
/// so the rule is written twice on purpose. Plain `{:.1}` turns 99.96 into
/// "100.0%", which is the one rounding error here that changes what an operator
/// does: a compliance report claiming a clean fleet stops the work. Values below
/// 100 cap at 99.9%. One decimal everywhere — the tab, the Trend tab, the workbook
/// and the report — so no two surfaces show one figure differently.
pub(crate) fn format_pct(pct: f64) -> String {
    let shown = if pct >= 100.0 {
        100.0
    } else {
        ((pct * 10.0).round() / 10.0).min(99.9)
    };
    format!("{shown:.1}%")
}

/// Whether a trend moved the good way, the bad way, or not at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrendVerdict {
    Flat,
    Better,
    Worse,
}

impl TrendVerdict {
    pub(crate) fn css_class(self) -> &'static str {
        match self {
            Self::Flat => "trend-delta",
            Self::Better => "trend-delta trend-better",
            Self::Worse => "trend-delta trend-worse",
        }
    }
}

/// Judges a trend's change. The direction that counts as "better" is a property of
/// the metric, passed in — it used to be chosen by comparing the card's *title* to
/// the string "Compliance", so renaming a card silently inverted its colouring.
///
/// Judged on the change as displayed (`percent` → tenths, otherwise whole units),
/// so a delta that prints as zero is never coloured as a movement.
pub(crate) fn trend_verdict(delta: f64, percent: bool, higher_is_better: bool) -> TrendVerdict {
    let shown = if percent {
        (delta * 10.0).round() / 10.0
    } else {
        delta.round()
    };
    if shown == 0.0 {
        TrendVerdict::Flat
    } else if (shown > 0.0) == higher_is_better {
        TrendVerdict::Better
    } else {
        TrendVerdict::Worse
    }
}

/// The signed change printed on a trend card: `+0.4 pts` / `-1.2 pts` for a
/// percentage, `+1,204` / `-12` for a count, and an unsigned zero when nothing moved.
/// Points, because 60% to 63% is +3 points and "+3%" reads as 61.8%.
///
/// Signed exactly once. The card used to prefix a `+` by hand *and* format with
/// `{:+}`, so every rising count read "++12".
pub(crate) fn trend_delta_label(delta: f64, percent: bool) -> String {
    if percent {
        let tenths = (delta * 10.0).round() / 10.0;
        if tenths == 0.0 {
            return "0.0 pts".to_string();
        }
        return format!("{tenths:+.1} pts");
    }
    let whole = delta.round();
    if whole == 0.0 {
        return "0".to_string();
    }
    let sign = if whole > 0.0 { '+' } else { '-' };
    format!("{sign}{}", group_thousands(whole.abs() as usize))
}

pub(crate) fn sev_class(sev: &str) -> &'static str {
    match sev {
        "Critical" => "sev sev-critical",
        "Important" => "sev sev-important",
        "Security" => "sev sev-security",
        "Moderate" => "sev sev-moderate",
        "Recommended" => "sev sev-recommended",
        "Low" => "sev sev-low",
        "Optional" => "sev sev-optional",
        "Unknown" => "sev sev-unknown",
        // Anything the backend's `Severity::label()` doesn't produce. Distinct from
        // `sev-unknown`, which is a severity NinjaOne *did* send and `from_raw`
        // couldn't map — that distinction is the difference between "low priority"
        // and "we don't know what this is", and both used to render identically.
        _ => "sev sev-none",
    }
}

pub(crate) fn status_class(status: &str) -> &'static str {
    match status {
        "INSTALLED" => "stat stat-installed",
        "APPROVED" => "stat stat-approved",
        "PENDING" => "stat stat-pending",
        "REJECTED" => "stat stat-rejected",
        "FAILED" => "stat stat-failed",
        _ => "stat",
    }
}

/// Presentation for an "Urgent Past SLA" table cell as (CSS class, label, title).
/// An aged backlog gets a ⚠ prefix so it reads without relying on color.
pub(crate) fn aged_badge(aged: usize) -> (&'static str, String, &'static str) {
    if aged > 0 {
        (
            "sev-critical",
            format!("⚠ {aged}"),
            "Past SLA — needs attention",
        )
    } else {
        ("", aged.to_string(), "")
    }
}

/// The runs that belong on one trend line, newest last.
///
/// History accumulates every completed query, and those queries did not all measure
/// the same thing: an OS-only run against a filtered scope is a different series
/// than a whole-fleet ALL run. Charting them together would read as the backlog
/// halving overnight when all that changed was the Type chip. So the newest record
/// defines the series and only records comparable with it are kept.
///
/// Returns at most `limit` records, keeping the most recent.
pub(crate) fn trend_series(history: &[RunRecord], limit: usize) -> Vec<RunRecord> {
    let Some(newest) = history.last() else {
        return Vec::new();
    };
    let mut series: Vec<RunRecord> = history
        .iter()
        .filter(|r| r.comparable_with(newest))
        .cloned()
        .collect();
    if series.len() > limit {
        series.drain(..series.len() - limit);
    }
    series
}

/// How many runs of the newest run's scope were computed under a different calculation
/// method, and so are left out of its trend. Different, not older: a run is stamped by
/// whether any patch was aged from its release date, so the method can go down as well
/// as up between two runs.
pub(crate) fn other_method_runs(history: &[RunRecord]) -> usize {
    let Some(newest) = history.last() else {
        return 0;
    };
    history
        .iter()
        .filter(|r| r.same_scope(newest) && r.method != newest.method)
        .count()
}

/// The Trend tab's note when [`other_method_runs`] left runs out: it is what explains
/// why the history seems to have restarted.
pub(crate) fn other_method_note(n: usize) -> Option<String> {
    (n > 0).then(|| {
        let (runs, verb) = if n == 1 {
            ("run", "is")
        } else {
            ("runs", "are")
        };
        format!(
            "{n} earlier {runs} of this scope used a different calculation method and {verb} \
             left out of these trends."
        )
    })
}

/// `(x, y)` points in a 0..=1 box for a sparkline over `values`, oldest first.
///
/// Y is inverted (0 is the top) so callers can use it as an SVG coordinate directly.
/// A flat series is drawn down the middle rather than divided by a zero range.
pub(crate) fn sparkline_points(values: &[f64]) -> Vec<(f64, f64)> {
    if values.is_empty() {
        return Vec::new();
    }
    if values.len() == 1 {
        return vec![(0.5, 0.5)];
    }
    let min = values.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let range = max - min;
    values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = i as f64 / (values.len() - 1) as f64;
            let y = if range <= f64::EPSILON {
                0.5
            } else {
                1.0 - (v - min) / range
            };
            (x, y)
        })
        .collect()
}
