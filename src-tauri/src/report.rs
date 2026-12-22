//! Renders a self-contained HTML executive report from a cached query result:
//! inline CSS + inline SVG charts, no external assets and no new dependencies, so
//! the file emails/shares cleanly and prints to PDF from any browser. Every piece
//! of NinjaOne text (org / device / patch names) is HTML-escaped before it is
//! interpolated, so a hostile name can't inject markup into the report.

use std::fmt::Write;

use crate::changes::{ChangeRow, RunChanges};

use crate::rows::{
    AgeBucket, ApprovalBacklog, ComplianceBucket, DeviceBacklog, DeviceBacklogList, DeviceSummary,
    FailureGroup, InstallLatency, OFFLINE_BACKLOG_NOTE, OrgSeverity, OsCompliance, PCT_BANDS,
    QueryResult, QueryScope, SeverityCounts, StuckDevice, TIME_TO_INSTALL_NOTE, TableCell,
    TableColumn, TimeToInstall, WORST_DEVICES_NOTE, calculation_notes, headline_figures, pct_band,
    uncounted_orgs_note,
};

/// At most this many table rows are rendered per section; a fleet-scale failure or
/// reboot list is summarized rather than dumped (a note records the truncation).
const MAX_TABLE_ROWS: usize = 100;

/// Bar color per severity band, in the same order as [`SeverityCounts::BANDS`].
///
/// Only the colors live here — the labels and the counts come from
/// `SeverityCounts::BANDS`, so this file no longer restates the vocabulary. The
/// length is tied to it by the array type, so adding a band without a color is a
/// compile error rather than a chart that silently drops a segment.
const SEVERITY_COLORS: [&str; SeverityCounts::BANDS.len()] = [
    "#dc2626", // Critical
    "#ea580c", // Important
    "#c026d3", // Security
    "#d97706", // Moderate
    "#0891b2", // Recommended
    "#2563eb", // Low
    "#6b7280", // Optional
    "#9ca3af", // Unknown
];

/// The severity bands as (label, count, color), derived rather than enumerated.
fn severity_bands(
    counts: &SeverityCounts,
) -> impl Iterator<Item = (&'static str, usize, &'static str)> + use<'_> {
    SeverityCounts::BANDS
        .iter()
        .zip(SEVERITY_COLORS)
        .map(move |((label, get), color)| (*label, get(counts), color))
}

/// Escapes the five HTML-significant characters so interpolated names can't inject
/// markup (or break the surrounding attribute/element) into the report.
fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Linear bar length: `value/max` of `track` pixels, guarding a zero/empty max and
/// clamping to the track so an out-of-range value never overshoots.
fn bar_len(value: f64, max: f64, track: f64) -> f64 {
    if max <= 0.0 {
        0.0
    } else {
        (value / max).clamp(0.0, 1.0) * track
    }
}

/// Bar color per [`PCT_BANDS`] entry (95% or more, 80% to under 95%, under 80%),
/// tied to it by the array type.
const PCT_BAND_COLORS: [&str; PCT_BANDS.len()] = ["#16a34a", "#d97706", "#dc2626"];

/// Within SLA bar color, by [`pct_band`].
fn compliance_color(pct: f64) -> &'static str {
    PCT_BAND_COLORS[pct_band(pct)]
}

/// The key under every Within SLA bar chart, so a printed color says what it means.
fn write_pct_legend(buf: &mut String) {
    buf.push_str("<ul class=\"legend\">");
    for ((_, label), color) in PCT_BANDS.iter().zip(PCT_BAND_COLORS) {
        let _ = write!(
            buf,
            "<li><span class=\"swatch\" style=\"background:{color}\"></span>Within SLA {label}</li>"
        );
    }
    buf.push_str("</ul>");
}

/// Sums the per-org pending-severity breakdowns into a single fleet total.
fn total_severity(by_org: &[OrgSeverity]) -> SeverityCounts {
    let mut t = SeverityCounts::default();
    for o in by_org {
        t += &o.counts;
    }
    t
}

/// The report's Content-Security-Policy. The page is self-contained — one `<style>`,
/// inline `style` attributes and inline SVG, nothing fetched and nothing run — so it
/// allows exactly that. Device, patch and organization names come from managed
/// endpoints and are escaped (`escape_html`); this is what still holds if one ever is
/// not: an injected script does not run, an image or form does not reach out, and a
/// `<base>` cannot re-point a link. `base-uri` and `form-action` are listed because
/// `default-src` does not cover them.
const REPORT_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

/// Builds the standalone HTML report. Infallible — writing into a `String` via
/// `std::fmt::Write` never errors.
pub fn render_report(result: &QueryResult) -> String {
    let mut buf = String::with_capacity(8 * 1024);
    buf.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    // First in the head, ahead of anything it governs.
    let _ = write!(
        buf,
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{REPORT_CSP}\">"
    );
    buf.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">");
    buf.push_str("<title>NinjaOne Patch Compliance Report</title><style>");
    buf.push_str(REPORT_CSS);
    buf.push_str("</style></head><body>");

    let generated = escape_html(&result.generated_at);
    // Both clocks, because they differ and the difference changes what the report
    // means. `generated_at` is when the join and rollups ran; `data_fetched_at` is
    // when the fleet data last came from NinjaOne, and a re-filter recomputes over a
    // warm cache with no round trip — so a report can be stamped *now* over data
    // that is much older. The in-app UI says "patch data as of …" for exactly this
    // reason; a printed report, which outlives the session and is read by people who
    // never saw the app, needs it more.
    let fetched = escape_html(&result.data_fetched_at);
    let _ = write!(
        buf,
        "<header><h1>NinjaOne Patch Compliance Report</h1>\
         <p class=\"meta\">Generated {generated} \u{00b7} {devices} devices \u{00b7} {rows} patch rows</p>\
         <p class=\"meta\">Patch data fetched from NinjaOne {fetched}</p>\
         <p class=\"meta\">Instance {instance} \u{00b7} NinjaOne Patch Toolkit v{version}</p>\
         <p class=\"meta\">SLA policy: {sla}</p>",
        devices = result.devices_total,
        rows = result.rows.len(),
        instance = escape_html(&result.instance),
        version = crate::export::APP_VERSION,
        sla = escape_html(&result.sla_policy.describe()),
    );
    // The headline figures, as the Compliance tab shows them, so the page answers
    // "how compliant is the fleet" before it says how the answer was reached.
    let headline: Vec<String> = headline_figures(
        &result.compliance_total,
        result.devices_offline,
        result.devices_unpatchable,
    )
    .iter()
    .map(|f| {
        format!(
            "<strong>{}</strong> {} ({})",
            escape_html(f.label),
            escape_html(&f.value),
            escape_html(&f.detail)
        )
    })
    .collect();
    let _ = write!(
        buf,
        "<p class=\"headline\">{}</p></header>",
        headline.join(" \u{00b7} ")
    );

    let _ = write!(
        buf,
        "<p class=\"meta\">{}</p>",
        escape_html(&crate::rows::compliance_scope_note(
            result.devices_offline,
            result.devices_unpatchable,
            result.patch_families
        ))
    );
    write_scope(&mut buf, &result.scope);

    buf.push_str("<section><h2>Changes since the previous run</h2>");
    write_changes(&mut buf, &result.changes);
    buf.push_str("</section>");

    buf.push_str("<section><h2>Compliance by organization</h2>");
    write_compliance_chart(&mut buf, &result.compliance, &result.compliance_total);
    if let Some(note) = uncounted_orgs_note(&result.uncounted_orgs) {
        let _ = write!(buf, "<p class=\"meta\">{}</p>", escape_html(&note));
    }
    buf.push_str("</section>");

    buf.push_str("<section><h2>Compliance by OS</h2>");
    write_os_compliance(&mut buf, &result.compliance_by_os);
    buf.push_str("</section>");

    buf.push_str("<section><h2>Pending patches by severity</h2>");
    write_severity_chart(&mut buf, &total_severity(&result.severity_by_org));
    buf.push_str("</section>");

    buf.push_str("<section><h2>Pending patch age (counted from NinjaOne's release date for the patch or from when it was first seen, whichever is earlier)</h2>");
    write_age_chart(&mut buf, &result.age_buckets);
    buf.push_str("</section>");

    buf.push_str("<section><h2>Approvals</h2>");
    write_approvals(&mut buf, &result.approvals);
    buf.push_str("</section>");

    buf.push_str("<section><h2>Worst devices</h2>");
    write_device_list(
        &mut buf,
        &result.worst_devices,
        &DeviceBacklog::WORST_COLUMNS,
        WORST_DEVICES_NOTE,
        "No online device in scope has a pending patch.",
    );
    buf.push_str("</section>");

    buf.push_str("<section><h2>Offline devices with a pending backlog</h2>");
    write_device_list(
        &mut buf,
        &result.offline_backlog,
        &DeviceBacklog::OFFLINE_COLUMNS,
        OFFLINE_BACKLOG_NOTE,
        "No offline device in scope is listed with pending patches.",
    );
    buf.push_str("</section>");

    buf.push_str("<section><h2>First seen \u{2192} installed</h2>");
    write_time_to_install(&mut buf, &result.time_to_install);
    buf.push_str("</section>");

    buf.push_str("<section><h2>Top patch failures</h2>");
    write_failures_table(&mut buf, &result.failures);
    buf.push_str("</section>");

    buf.push_str("<section><h2>Devices needing reboot</h2>");
    write_reboot_table(&mut buf, &result.devices);
    buf.push_str("</section>");

    // What every figure above means, from the result's own policy, families and
    // first-seen record — the same definitions the app and the workbook print.
    buf.push_str("<section><h2>How these numbers are calculated</h2><dl class=\"scope\">");
    for (term, meaning) in calculation_notes(
        &result.sla_policy,
        result.patch_families,
        &result.first_seen,
    ) {
        let _ = write!(
            buf,
            "<dt>{}</dt><dd>{}</dd>",
            escape_html(term),
            escape_html(&meaning)
        );
    }
    buf.push_str("</dl></section>");

    buf.push_str(
        "<footer>Generated by NinjaOne Patch Toolkit \u{2014} read-only reporting. \
         Print to PDF to share.</footer></body></html>",
    );
    buf
}

/// Renders the facets the query ran under as a label/value list under the header.
///
/// Without it two reports off the same fleet — one scoped to a single organization
/// and CRITICAL-only, one unfiltered — are indistinguishable once printed, while
/// every number in them describes a different population. Values are escaped like
/// every other piece of NinjaOne (and operator) text on the page: an organization
/// name and a free-text search both land here verbatim.
///
/// Two lists, because the two tiers reach different sections: the device scope and
/// patch type narrow everything below, while status, severity, search and the date
/// windows narrow only the detail rows the failures table is built from — the
/// compliance, severity and age sections are computed from the unnarrowed current
/// feed. The in-app Compliance tab says so; a printed header that listed
/// "Severity: CRITICAL" above those charts with no such note read as a
/// critical-only backlog.
fn write_scope(buf: &mut String, scope: &QueryScope) {
    for (caption, facets) in [
        ("Filters (every section)", &scope.facets),
        (
            "Patch filters (First seen \u{2192} installed and Top patch failures only)",
            &scope.patch_facets,
        ),
    ] {
        if facets.is_empty() {
            continue;
        }
        let _ = write!(buf, "<p class=\"meta scope-caption\">{caption}</p>");
        buf.push_str("<dl class=\"scope\">");
        for (label, value) in facets {
            let _ = write!(
                buf,
                "<dt>{}</dt><dd>{}</dd>",
                escape_html(label),
                escape_html(value)
            );
        }
        buf.push_str("</dl>");
    }
}

/// Renders a horizontal compliance-bar SVG from `(label, pct)` rows — shared by the
/// per-organization and per-OS compliance sections. Labels are HTML-escaped.
fn write_compliance_bars(buf: &mut String, rows: &[(String, f64)]) {
    if rows.is_empty() {
        buf.push_str("<p class=\"empty\">No compliance data for this query.</p>");
        return;
    }
    let track = 320.0_f64;
    let bar_x = 210_i32;
    let row_h = 30_i32;
    let height = rows.len() as i32 * row_h + 12;
    let width = bar_x + track as i32 + 64;
    let _ = write!(
        buf,
        "<svg class=\"chart\" role=\"img\" viewBox=\"0 0 {width} {height}\" width=\"{width}\" height=\"{height}\">"
    );
    for (i, (label, pct)) in rows.iter().enumerate() {
        let cy = i as i32 * row_h + row_h / 2 + 6;
        let rect_y = cy - 8;
        let text_y = cy + 4;
        let bar = bar_len(*pct, 100.0, track);
        let color = compliance_color(*pct);
        let label = escape_html(label);
        let val_x = bar_x as f64 + track + 8.0;
        let _ = write!(
            buf,
            "<text x=\"0\" y=\"{text_y}\" class=\"lbl\">{label}</text>\
             <rect class=\"track\" x=\"{bar_x}\" y=\"{rect_y}\" width=\"{track:.0}\" height=\"16\" rx=\"3\"/>\
             <rect x=\"{bar_x}\" y=\"{rect_y}\" width=\"{bar:.1}\" height=\"16\" rx=\"3\" fill=\"{color}\"/>\
             <text x=\"{val_x:.0}\" y=\"{text_y}\" class=\"val\">{shown}</text>",
            shown = crate::rows::format_pct(*pct)
        );
    }
    buf.push_str("</svg>");
}

/// The "Compliance by organization" section: the Within SLA bar chart plus the
/// detail table, so the pending/urgent counts and the approval split reach the
/// printed report the same way they reach the workbook's Compliance sheet. The table
/// ends with the fleet total once there are two organizations to total.
fn write_compliance_chart(
    buf: &mut String,
    compliance: &[ComplianceBucket],
    total: &ComplianceBucket,
) {
    // The total takes the last of the table's rows, so it is never the one cut.
    let with_total = compliance.len() >= 2;
    let shown = compliance
        .len()
        .min(MAX_TABLE_ROWS - usize::from(with_total));
    // The chart draws the organizations the table lists, so the note below covers
    // both; uncapped, a large tenant's chart ran to thousands of bars.
    let bars: Vec<(String, f64)> = compliance
        .iter()
        .take(shown)
        .map(|b| (b.organization.clone(), b.within_sla_pct))
        .collect();
    write_compliance_bars(buf, &bars);
    if compliance.is_empty() {
        return;
    }
    write_pct_legend(buf);
    let mut rows: Vec<&ComplianceBucket> = compliance.iter().take(shown).collect();
    if with_total {
        rows.push(total);
    }
    write_table(buf, &ComplianceBucket::COLUMNS, &rows);
    if compliance.len() > shown {
        let _ = write!(
            buf,
            "<p class=\"empty\">Showing {shown} of {} organizations; the total covers all of \
             them.</p>",
            compliance.len()
        );
    }
}

/// The approval workflow: fleet totals of the two approval columns, then the
/// devices whose approved patches have not installed past the SLA window — the
/// agent-trouble signal. Totals first, because a clean table under a large
/// "approved, not installed" number means "recent", not "fine".
fn write_approvals(buf: &mut String, approvals: &ApprovalBacklog) {
    let _ = write!(
        buf,
        "<p class=\"meta\">{} awaiting approval \u{00b7} {} approved, not installed</p>",
        approvals.awaiting_approval, approvals.approved_not_installed
    );
    let days = approvals.stuck_after_days;
    if approvals.stuck_devices.is_empty() {
        let _ = write!(
            buf,
            "<p class=\"empty\">No approved patch has gone uninstalled for more than \
             {days} days since first seen.</p>"
        );
        return;
    }
    let _ = write!(
        buf,
        "<p class=\"meta\">Approved patches still not installed more than {days} days \
         after NinjaOne first reported them \u{2014} {} patches on {} devices. Usually a \
         sign the agent is not applying patches.</p>",
        approvals.stuck_patches, approvals.stuck_devices_total
    );
    let rows: Vec<&StuckDevice> = approvals.stuck_devices.iter().collect();
    write_table(buf, &StuckDevice::COLUMNS, &rows);
    if approvals.stuck_devices_total > MAX_TABLE_ROWS.min(approvals.stuck_devices.len()) {
        let _ = write!(
            buf,
            "<p class=\"empty\">Showing the oldest {} of {} devices; the workbook lists every one.</p>",
            MAX_TABLE_ROWS.min(approvals.stuck_devices.len()),
            approvals.stuck_devices_total
        );
    }
}

/// The "Compliance by OS" section: the same bar chart as the per-org view, plus a
/// detail table carrying the pending/aged counts.
fn write_os_compliance(buf: &mut String, by_os: &[OsCompliance]) {
    // The same capped slice the table lists, so the note below covers the chart too.
    let rows: Vec<(String, f64)> = by_os
        .iter()
        .take(MAX_TABLE_ROWS)
        .map(|b| (b.os.clone(), b.within_sla_pct))
        .collect();
    write_compliance_bars(buf, &rows);
    if by_os.is_empty() {
        return;
    }
    // Through the shared columns, like the failures and reboot tables. Hand-rolled,
    // this had already drifted from `OsCompliance::COLUMNS` in two ways the workbook
    // did not share: the header read "Compliance" against the canonical
    // "Compliance %", and the value was `{:.0}%` — a literal percent sign at zero
    // decimals — where `pct_cell` emits a number rounded to one. The same refactor
    // that unified the other tables skipped this one, so it kept the exact defect
    // class that refactor existed to remove.
    let rows: Vec<&OsCompliance> = by_os.iter().collect();
    write_table(buf, &OsCompliance::COLUMNS, &rows);
    // The failures and reboot tables both disclose truncation; this one silently
    // dropped everything past the cap, so a fleet with more than MAX_TABLE_ROWS
    // distinct OS versions read as complete.
    if by_os.len() > MAX_TABLE_ROWS {
        let _ = write!(
            buf,
            "<p class=\"empty\">Showing the top {MAX_TABLE_ROWS} of {} operating systems.</p>",
            by_os.len()
        );
    }
}

fn write_severity_chart(buf: &mut String, total: &SeverityCounts) {
    // Derived from the same `SEVERITY_BANDS` the segments below are drawn from, so
    // the denominator cannot diverge from the numerators. It used to be a
    // hand-written sum that omitted `security` and `recommended` — the two bands
    // NinjaOne uses most on third-party patches (which carry the grade in `impact`).
    // A backlog made up only of those read as `sum == 0` and printed "No pending
    // patches" while the in-app chart on the same cached result showed thousands;
    // a mixed backlog overflowed the fixed-width track and clipped the low bands off
    // the right while overstating every visible width.
    let sum = total.total();
    if sum == 0 {
        buf.push_str("<p class=\"empty\">No pending patches.</p>");
        return;
    }
    let track = 620.0_f64;
    let _ = write!(
        buf,
        "<svg class=\"chart\" role=\"img\" viewBox=\"0 0 {w} 34\" width=\"{w}\" height=\"34\">",
        w = track as i32
    );
    let mut x = 0.0_f64;
    for (_, v, color) in severity_bands(total) {
        if v == 0 {
            continue;
        }
        let seg = v as f64 / sum as f64 * track;
        let _ = write!(
            buf,
            "<rect x=\"{x:.1}\" y=\"5\" width=\"{seg:.1}\" height=\"24\" fill=\"{color}\"/>"
        );
        x += seg;
    }
    buf.push_str("</svg><ul class=\"legend\">");
    for (label, v, color) in severity_bands(total) {
        if v == 0 {
            continue;
        }
        let _ = write!(
            buf,
            "<li><span class=\"swatch\" style=\"background:{color}\"></span>{label}: {v}</li>"
        );
    }
    buf.push_str("</ul>");
}

fn write_age_chart(buf: &mut String, buckets: &[AgeBucket]) {
    let max = buckets.iter().map(|b| b.count).max().unwrap_or(0);
    if max == 0 {
        buf.push_str("<p class=\"empty\">No pending patches.</p>");
        return;
    }
    let bar_w = 80_i32;
    let gap = 24_i32;
    let full_h = 140.0_f64;
    let top_pad = 16_i32;
    let width = gap + buckets.len() as i32 * (bar_w + gap);
    let height = full_h as i32 + top_pad + 24;
    let baseline = top_pad as f64 + full_h;
    let _ = write!(
        buf,
        "<svg class=\"chart\" role=\"img\" viewBox=\"0 0 {width} {height}\" width=\"{width}\" height=\"{height}\">"
    );
    for (i, b) in buckets.iter().enumerate() {
        let h = bar_len(b.count as f64, max as f64, full_h);
        let x = gap + i as i32 * (bar_w + gap);
        let y = baseline - h;
        let cx = x + bar_w / 2;
        let label = escape_html(&b.label);
        let _ = write!(
            buf,
            "<rect x=\"{x}\" y=\"{y:.1}\" width=\"{bar_w}\" height=\"{h:.1}\" rx=\"3\" fill=\"#2563eb\"/>\
             <text x=\"{cx}\" y=\"{ty:.1}\" class=\"bar-val\" text-anchor=\"middle\">{count}</text>\
             <text x=\"{cx}\" y=\"{ly}\" class=\"bar-lbl\" text-anchor=\"middle\">{label}</text>",
            ty = y - 4.0,
            ly = baseline as i32 + 16,
            count = b.count
        );
    }
    buf.push_str("</svg>");
}

/// Renders one table from a shared column definition: headers and cells both come
/// from the same list the Excel exporter writes, so the two renderings of one
/// cached result cannot disagree about the columns. They previously did — this
/// report omitted `Patch Type` from the failures table entirely, and headed the
/// reboot table "Role"/"Pending patches" against the workbook's "Device
/// Role"/"Pending Patches".
///
/// At most [`MAX_TABLE_ROWS`]; the caller says when that left some out.
fn write_table<T>(buf: &mut String, columns: &[TableColumn<T>], rows: &[&T]) {
    write_rows(buf, columns, &rows[..rows.len().min(MAX_TABLE_ROWS)]);
}

/// [`write_table`] without its cap, for a caller that has applied its own.
fn write_rows<T>(buf: &mut String, columns: &[TableColumn<T>], rows: &[&T]) {
    buf.push_str("<table><thead><tr>");
    for (title, _) in columns {
        let _ = write!(buf, "<th>{}</th>", escape_html(title));
    }
    buf.push_str("</tr></thead><tbody>");
    for item in rows {
        buf.push_str("<tr>");
        for (_, value) in columns {
            match value(item) {
                // An em dash reads better than a blank cell in a printed report.
                TableCell::Text(s) if s.is_empty() => buf.push_str("<td>\u{2014}</td>"),
                TableCell::Text(s) => {
                    let _ = write!(buf, "<td>{}</td>", escape_html(&s));
                }
                TableCell::Count(n) => {
                    let _ = write!(buf, "<td class=\"num\">{n}</td>");
                }
                TableCell::Number(n) => {
                    // One decimal, so a whole-number percentage reads "50.0" beside
                    // "87.5" rather than "50".
                    let _ = write!(buf, "<td class=\"num\">{n:.1}</td>");
                }
                // The same spelling the rows carry as text, so the report reads the
                // way the app and the old text-dated workbook did.
                TableCell::DateTime(ts) => match ts.and_then(crate::rows::utc_text) {
                    Some(when) => {
                        let _ = write!(buf, "<td>{when}</td>");
                    }
                    None => buf.push_str("<td>\u{2014}</td>"),
                },
            }
        }
        buf.push_str("</tr>");
    }
    buf.push_str("</tbody></table>");
}

/// The changes section: the headline (which also says when there is no baseline),
/// the caveats that decide how the counts read, then the listed changes. Each kind of
/// change is capped on its own, so a long newly pending list cannot push the resolved
/// and newly failed ones out of the table.
fn write_changes(buf: &mut String, changes: &RunChanges) {
    let _ = write!(
        buf,
        "<p class=\"meta\">{}</p>",
        escape_html(&changes.headline())
    );
    if changes.previous_at.is_none() {
        return;
    }
    for note in changes.notes() {
        let _ = write!(buf, "<p class=\"empty\">{}</p>", escape_html(&note));
    }
    let groups = changes
        .groups()
        .map(|(change, total, items)| (change, total, &items[..items.len().min(MAX_TABLE_ROWS)]));
    let rows: Vec<ChangeRow> = groups
        .iter()
        .flat_map(|&(change, _, shown)| ChangeRow::of(change, shown))
        .collect();
    if rows.is_empty() {
        return;
    }
    let refs: Vec<&ChangeRow> = rows.iter().collect();
    write_rows(buf, &ChangeRow::COLUMNS, &refs);
    for (change, total, shown) in groups {
        if total > shown.len() {
            let _ = write!(
                buf,
                "<p class=\"empty\">{change}: showing the first {} of {total}.</p>",
                shown.len()
            );
        }
    }
}

fn write_failures_table(buf: &mut String, failures: &[FailureGroup]) {
    if failures.is_empty() {
        buf.push_str(
            "<p class=\"empty\">No patch failures in this query. \
             Select the FAILED status and run a query to analyze failures.</p>",
        );
        return;
    }
    let rows: Vec<&FailureGroup> = failures.iter().collect();
    write_table(buf, &FailureGroup::COLUMNS, &rows);
    if failures.len() > MAX_TABLE_ROWS {
        let _ = write!(
            buf,
            "<p class=\"empty\">Showing the top {MAX_TABLE_ROWS} of {} failing patches.</p>",
            failures.len()
        );
    }
}

/// One of the two capped device lists, with the note saying what it covers and —
/// when capped — how many devices qualified in all.
fn write_device_list(
    buf: &mut String,
    list: &DeviceBacklogList,
    columns: &[TableColumn<DeviceBacklog>],
    note: &str,
    empty: &str,
) {
    if list.devices.is_empty() {
        let _ = write!(buf, "<p class=\"empty\">{}</p>", escape_html(empty));
        return;
    }
    let rows: Vec<&DeviceBacklog> = list.devices.iter().collect();
    write_table(buf, columns, &rows);
    if list.devices_total > list.devices.len() {
        let _ = write!(
            buf,
            "<p class=\"empty\">Showing the top {} of {} devices.</p>",
            list.devices.len(),
            list.devices_total
        );
    }
    let _ = write!(buf, "<p class=\"meta\">{}</p>", escape_html(note));
}

fn write_time_to_install(buf: &mut String, t: &TimeToInstall) {
    if let Some(reason) = t.empty_reason() {
        let _ = write!(buf, "<p class=\"empty\">{}</p>", escape_html(reason));
        return;
    }
    let rows = t.table_rows();
    write_table(buf, &InstallLatency::COLUMNS, &rows);
    let _ = write!(
        buf,
        "<p class=\"meta\">{}</p>",
        escape_html(TIME_TO_INSTALL_NOTE)
    );
}

fn write_reboot_table(buf: &mut String, devices: &[DeviceSummary]) {
    let reboot: Vec<&DeviceSummary> = devices.iter().filter(|d| d.needs_reboot).collect();
    if reboot.is_empty() {
        buf.push_str("<p class=\"empty\">No devices are waiting on a reboot.</p>");
        return;
    }
    write_table(buf, &DeviceSummary::COLUMNS, &reboot);
    if reboot.len() > MAX_TABLE_ROWS {
        let _ = write!(
            buf,
            "<p class=\"empty\">Showing {MAX_TABLE_ROWS} of {} devices needing reboot.</p>",
            reboot.len()
        );
    }
}

/// Print-friendly light theme — no external fonts/assets so the report renders
/// identically offline and prints cleanly.
const REPORT_CSS: &str = "\
*{box-sizing:border-box}\
body{font-family:-apple-system,Segoe UI,Roboto,Helvetica,Arial,sans-serif;color:#1f2937;\
max-width:900px;margin:0 auto;padding:32px;line-height:1.4}\
header{border-bottom:2px solid #1f2a37;padding-bottom:12px;margin-bottom:8px}\
h1{font-size:22px;margin:0 0 4px}\
.meta{color:#6b7280;font-size:13px;margin:0}\
.headline{font-size:14px;margin:8px 0 0}\
.scope{display:grid;grid-template-columns:max-content 1fr;gap:2px 14px;\
margin:10px 0 0;font-size:12px;page-break-inside:avoid}\
.scope dt{color:#6b7280}\
.scope dd{margin:0;color:#374151}\
section{margin:24px 0;page-break-inside:avoid}\
h2{font-size:16px;border-left:4px solid #1f2a37;padding-left:8px;margin:0 0 12px}\
table{border-collapse:collapse;width:100%;font-size:13px}\
th,td{text-align:left;padding:6px 8px;border-bottom:1px solid #e5e7eb;vertical-align:top}\
th{background:#f3f4f6}\
td.num{text-align:right;font-variant-numeric:tabular-nums}\
.empty{color:#6b7280;font-style:italic}\
.chart{max-width:100%;height:auto}\
.chart .track{fill:#e5e7eb}\
.chart .lbl,.chart .val,.chart .bar-val,.chart .bar-lbl{font:12px sans-serif;fill:#374151}\
.legend{list-style:none;display:flex;flex-wrap:wrap;gap:12px;padding:8px 0 0;margin:0;font-size:12px}\
.legend li{display:flex;align-items:center;gap:6px}\
.swatch{width:12px;height:12px;border-radius:2px;display:inline-block}\
footer{margin-top:32px;color:#9ca3af;font-size:11px;border-top:1px solid #e5e7eb;padding-top:8px}\
@media print{body{padding:0}}";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rows::PatchFamilies;

    /// A report is printed, emailed and read months later by people who never saw
    /// the app. `generated_at` is the join clock, not the data clock — a re-filter
    /// recomputes over a warm cache — so the header has to carry both or it dates
    /// the fleet to the moment someone pressed a button.
    #[test]
    fn the_header_states_when_the_patch_data_was_fetched() {
        let mut result = sample_result();
        result.generated_at = "2026-05-02 09:15:00 UTC".into();
        result.data_fetched_at = "2026-05-02 08:40:00 UTC".into();
        let html = render_report(&result);
        assert!(
            html.contains("Generated 2026-05-02 09:15:00 UTC"),
            "the join clock is still stated"
        );
        assert!(
            html.contains("Patch data fetched from NinjaOne 2026-05-02 08:40:00 UTC"),
            "and the data clock beside it"
        );
    }

    /// A printed report names the instance it came from, the build that wrote it
    /// and the SLA policy its aging figures used — the result's policy, which may
    /// differ from Settings by the time the report is saved.
    #[test]
    fn the_header_states_the_instance_version_and_sla_policy() {
        let mut result = sample_result();
        result.instance = "https://eu.ninjarmm.com".into();
        result.sla_policy.by_severity.critical = Some(7);
        let html = render_report(&result);
        assert!(html.contains("Instance https://eu.ninjarmm.com"));
        assert!(html.contains(&format!(
            "NinjaOne Patch Toolkit v{}",
            crate::export::APP_VERSION
        )));
        assert!(html.contains("SLA policy: 30 days (default); Critical 7 days"));
    }

    /// The bar charts draw the organizations and OSes their tables list, capped the
    /// same way and covered by the same "Showing N of M" note — not every one.
    #[test]
    fn the_compliance_charts_are_capped_like_their_tables() {
        let bars = |html: &str| html.matches("class=\"lbl\"").count();
        let orgs: Vec<ComplianceBucket> = (0..MAX_TABLE_ROWS + 50)
            .map(|i| ComplianceBucket {
                organization: format!("org-{i}"),
                ..ComplianceBucket::default()
            })
            .collect();
        let mut buf = String::new();
        write_compliance_chart(&mut buf, &orgs, &ComplianceBucket::default());
        assert_eq!(bars(&buf), MAX_TABLE_ROWS - 1, "one table row is the total");
        assert!(buf.contains(&format!(
            "Showing {} of {} organizations",
            MAX_TABLE_ROWS - 1,
            orgs.len()
        )));

        let template = sample_result().compliance_by_os[0].clone();
        let oses: Vec<OsCompliance> = (0..MAX_TABLE_ROWS + 50)
            .map(|i| OsCompliance {
                os: format!("os-{i}"),
                ..template.clone()
            })
            .collect();
        let mut buf = String::new();
        write_os_compliance(&mut buf, &oses);
        assert_eq!(bars(&buf), MAX_TABLE_ROWS);
        assert!(buf.contains(&format!(
            "Showing the top {MAX_TABLE_ROWS} of {} operating systems",
            oses.len()
        )));
    }

    /// The device lists and the install-time table render through their shared
    /// columns, disclose a cap, and say why the install-time table is empty.
    #[test]
    fn the_backlog_and_install_time_sections_render() {
        use crate::rows::{DeviceBacklog, InstallLatency};
        let mut result = sample_result();
        let html = render_report(&result);
        assert!(html.contains("No online device in scope has a pending patch."));
        assert!(html.contains("Select the Installed status"));

        result.worst_devices = DeviceBacklogList {
            devices: vec![DeviceBacklog {
                device_id: 1,
                device_name: "<b>web-01</b>".into(),
                organization: "Contoso".into(),
                os_name: None,
                pending: SeverityCounts {
                    critical: 1,
                    ..Default::default()
                },
                pending_total: 1,
                past_sla: 1,
                oldest_first_seen: None,
                oldest_first_seen_ts: None,
                latest_collected: None,
                latest_collected_ts: None,
                last_contact: None,
                last_contact_ts: None,
            }],
            devices_total: 30,
        };
        result.time_to_install = TimeToInstall {
            installs_queried: true,
            overall: Some(InstallLatency {
                group: "Overall",
                label: "All installs".into(),
                samples: 3,
                median_days: 4.0,
                p90_days: 10.0,
            }),
            ..Default::default()
        };
        let html = render_report(&result);
        for (title, _) in DeviceBacklog::WORST_COLUMNS {
            assert!(html.contains(&format!("<th>{}</th>", escape_html(title))));
        }
        assert!(
            html.contains("&lt;b&gt;web-01&lt;/b&gt;"),
            "device names are escaped"
        );
        assert!(html.contains("Showing the top 1 of 30 devices."));
        assert!(html.contains("<td>Critical 1</td>"));
        assert!(html.contains("<td>All installs</td>"));
        assert!(html.contains(&escape_html(TIME_TO_INSTALL_NOTE)));
    }

    /// Two reports off the same fleet under different filters must not be
    /// indistinguishable once printed — every number in them describes a different
    /// population. Operator- and NinjaOne-supplied text lands here verbatim, so it
    /// is escaped like everything else on the page.
    #[test]
    fn the_header_lists_the_facets_the_query_ran_under() {
        let mut result = sample_result();
        result.scope = QueryScope {
            facets: vec![
                ("Organizations", "Contoso & Co".to_string()),
                ("Patch type", "OS patches only".to_string()),
            ],
            patch_facets: vec![
                ("Status", "Pending, Failed".to_string()),
                ("Search", "<script>".to_string()),
            ],
            ..Default::default()
        };
        let html = render_report(&result);
        assert!(html.contains("<dt>Organizations</dt><dd>Contoso &amp; Co</dd>"));
        assert!(html.contains("<dt>Patch type</dt><dd>OS patches only</dd>"));
        assert!(html.contains("<dt>Status</dt><dd>Pending, Failed</dd>"));
        // Each tier under a caption naming the sections it reaches, in order.
        let every = html.find("Filters (every section)").expect("fleet caption");
        let patch = html
            .find("Patch filters (First seen \u{2192} installed and Top patch failures only)")
            .expect("patch caption");
        let orgs = html.find("<dt>Organizations</dt>").unwrap();
        let status = html.find("<dt>Status</dt>").unwrap();
        assert!(every < orgs && orgs < patch && patch < status);
        assert!(
            html.contains("<dd>&lt;script&gt;</dd>") && !html.contains("<dd><script></dd>"),
            "a free-text search reaches the page verbatim and must be escaped"
        );
    }

    /// The HTML report and the Excel workbook render the same `FailureGroup` list,
    /// so they must agree on the columns. They previously did not: the workbook had
    /// seven, the report six, silently missing `Patch Type`.
    #[test]
    fn the_failure_table_renders_every_shared_column() {
        let html = render_report(&sample_result());
        for (title, _) in FailureGroup::COLUMNS {
            assert!(
                html.contains(&format!("<th>{title}</th>")),
                "failure table is missing the {title:?} column"
            );
        }
        // And the value that used to be dropped actually reaches the cell.
        assert!(
            html.contains("<td>OS</td>"),
            "Patch Type's value must be rendered, not just its header"
        );
    }

    /// The reboot table had its own hardcoded `<th>` row and had already drifted
    /// from the workbook it mirrors — "Role" against "Device Role", "Pending
    /// patches" against "Pending Patches". Both now read `DeviceSummary::COLUMNS`,
    /// so this fails if either renderer starts inventing its own headings again.
    #[test]
    fn the_reboot_table_renders_every_shared_column() {
        let html = render_report(&sample_result());
        for (title, _) in DeviceSummary::COLUMNS {
            assert!(
                html.contains(&format!("<th>{title}</th>")),
                "reboot table is missing the {title:?} column"
            );
        }
        assert!(
            !html.contains("<th>Role</th>") && !html.contains("<th>Pending patches</th>"),
            "the old divergent headings must be gone, not merely joined by the shared ones"
        );
    }

    /// The approval split reaches the report through the shared compliance columns
    /// (both tables), and the stuck-approvals table through its own — escaped like
    /// every other NinjaOne name on the page.
    #[test]
    fn the_approval_split_and_stuck_devices_are_reported() {
        let html = render_report(&sample_result());
        let titles = ComplianceBucket::COLUMNS
            .iter()
            .map(|(t, _)| *t)
            .chain(StuckDevice::COLUMNS.iter().map(|(t, _)| *t));
        for title in titles {
            assert!(
                html.contains(&format!("<th>{title}</th>")),
                "missing {title:?}"
            );
        }
        assert!(html.contains("2 awaiting approval \u{00b7} 1 approved, not installed"));
        assert!(html.contains("more than 30 days"));
        assert!(html.contains("&lt;b&gt;web-01&lt;/b&gt;") && !html.contains("<b>web-01</b>"));
    }

    /// The by-OS compliance table was the one table the shared-column refactor
    /// skipped, and it had already drifted: "Compliance" against the canonical
    /// "Compliance %", and `{:.0}%` against `pct_cell`'s one-decimal number. This is
    /// the same guard the failures and reboot tables carry.
    #[test]
    fn the_os_compliance_table_renders_every_shared_column() {
        let html = render_report(&sample_result());
        for (title, _) in OsCompliance::COLUMNS {
            assert!(
                html.contains(&format!("<th>{title}</th>")),
                "by-OS compliance table is missing the {title:?} column"
            );
        }
        assert!(
            !html.contains("<th>Compliance</th>"),
            "the old divergent heading must be gone, not merely joined by the shared one"
        );
    }

    /// Every color has a band and vice versa; the array types tie the lengths, and
    /// this pins the pairing to the declared order.
    #[test]
    fn severity_bands_pair_each_label_with_its_color() {
        let counts = SeverityCounts {
            critical: 1,
            important: 1,
            security: 1,
            moderate: 1,
            recommended: 1,
            low: 1,
            optional: 1,
            unknown: 1,
        };
        let bands: Vec<_> = severity_bands(&counts).collect();
        assert_eq!(bands.len(), SeverityCounts::BANDS.len());
        assert_eq!(bands[0].0, "Critical");
        assert_eq!(bands[0].2, "#dc2626");
        assert_eq!(bands[bands.len() - 1].0, "Unknown");
        assert_eq!(bands[bands.len() - 1].2, "#9ca3af");
        assert_eq!(counts.total(), 8);
    }

    /// A backlog made up only of NinjaOne's two non-MSRC classifications must chart
    /// normally. The hand-written denominator used to omit both, so this printed
    /// "No pending patches" while the in-app chart showed thousands.
    #[test]
    fn a_classification_only_backlog_still_charts() {
        let mut buf = String::new();
        let counts = SeverityCounts {
            security: 40,
            recommended: 60,
            ..Default::default()
        };
        write_severity_chart(&mut buf, &counts);
        assert!(!buf.contains("No pending patches"), "got: {buf}");
        assert!(buf.contains("Security: 40"));
        assert!(buf.contains("Recommended: 60"));
        // Segment widths must fill the track exactly, not overflow it.
        assert!(buf.contains("width=\"248.0\""), "got: {buf}");
        assert!(buf.contains("width=\"372.0\""), "got: {buf}");
    }

    #[test]
    fn escape_html_escapes_markup() {
        assert_eq!(
            escape_html("<b>&\"'"),
            "&lt;b&gt;&amp;&quot;&#39;",
            "all five HTML-significant characters are escaped"
        );
        assert_eq!(escape_html("plain text"), "plain text");
    }

    #[test]
    fn severity_chart_renders_a_backlog_of_only_security_and_recommended() {
        // The denominator used to omit these two bands, so a backlog made up only of
        // them summed to zero and the report printed "No pending patches" while the
        // in-app chart on the same data showed thousands.
        let total = SeverityCounts {
            security: 1_204,
            recommended: 87,
            ..SeverityCounts::default()
        };
        let mut buf = String::new();
        write_severity_chart(&mut buf, &total);

        assert!(
            !buf.contains("No pending patches"),
            "1,291 pending patches must not render as an empty chart: {buf}"
        );
        assert!(buf.contains("<rect"), "segments must be drawn");
    }

    #[test]
    fn severity_segments_never_overflow_the_track() {
        // With the two omitted bands populated alongside counted ones, the segments
        // summed to more than the denominator and ran past the fixed-width viewBox,
        // clipping the low bands and overstating every visible width.
        let total = SeverityCounts {
            critical: 10,
            important: 10,
            security: 40,
            moderate: 10,
            recommended: 20,
            low: 10,
            optional: 5,
            unknown: 5,
        };
        let mut buf = String::new();
        write_severity_chart(&mut buf, &total);

        // Sum every rendered segment width and compare against the 620px track.
        let widths: Vec<f64> = buf
            .split("width=\"")
            .skip(2) // the <svg> width, then the first rect
            .filter_map(|s| s.split('"').next())
            .filter_map(|s| s.parse::<f64>().ok())
            .collect();
        assert_eq!(widths.len(), 8, "all eight bands are populated");
        let painted: f64 = widths.iter().sum();
        assert!(
            painted <= 620.5,
            "segments must tile the 620px track, not overflow it (painted {painted:.1}px)"
        );
        assert!(
            painted > 619.0,
            "a fully-populated breakdown should fill the track (painted {painted:.1}px)"
        );
    }

    #[test]
    fn bar_len_guards_zero_max_and_clamps() {
        assert_eq!(bar_len(50.0, 0.0, 100.0), 0.0, "zero max → no bar");
        assert_eq!(bar_len(50.0, 100.0, 200.0), 100.0);
        assert_eq!(bar_len(150.0, 100.0, 200.0), 200.0, "over-range clamps");
    }

    #[test]
    fn total_severity_sums_each_band_across_orgs() {
        let by_org = vec![
            OrgSeverity {
                organization: "A".into(),
                counts: SeverityCounts {
                    critical: 2,
                    important: 1,
                    ..Default::default()
                },
            },
            OrgSeverity {
                organization: "B".into(),
                counts: SeverityCounts {
                    critical: 3,
                    low: 4,
                    ..Default::default()
                },
            },
        ];
        let t = total_severity(&by_org);
        assert_eq!(t.critical, 5);
        assert_eq!(t.important, 1);
        assert_eq!(t.low, 4);
    }

    /// The report declares a policy that lets its own styles render and nothing
    /// else run or load, ahead of every element it governs — the backstop behind
    /// the escaping of the endpoint-supplied names it prints.
    #[test]
    fn the_report_runs_nothing_and_loads_nothing() {
        let html = render_report(&sample_result());
        let csp = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; \
                   style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\">";
        let at = html.find(csp).expect("the policy is declared");
        assert!(
            at < html.find("<style>").expect("the stylesheet"),
            "declared before the stylesheet"
        );
        // The sample's names carry markup, escaped; nothing the page itself writes
        // needs the policy to allow more.
        for tag in ["<script", "<img", "<link", "<iframe", "<object", "<form"] {
            assert!(!html.contains(tag), "the report writes no {tag}");
        }
    }

    fn sample_result() -> QueryResult {
        QueryResult {
            rows: Vec::new(),
            devices: vec![DeviceSummary {
                device_id: 1,
                device_name: "web-01".into(),
                organization: "Contoso".into(),
                location: Some("HQ".into()),
                device_role: None,
                os_name: Some("Windows Server 2022".into()),
                node_class: None,
                needs_reboot: true,
                reboot_reason: None,
                offline: false,
                pending_count: 3,
                rollup_scope: crate::rows::RollupScope::Included,
                pending_by_severity: SeverityCounts::default(),
                past_sla: 0,
                urgent_past_sla: 0,
                failed_installs: None,
                last_contact: None,
                last_contact_ts: None,
                vulnerabilities: None,
            }],
            compliance: vec![ComplianceBucket {
                // A hostile org name must be escaped, not rendered as markup.
                organization: "<script>alert(1)</script>".into(),
                devices_total: 10,
                devices_within_sla: 9,
                within_sla_pct: 90.0,
                devices_fully_patched: 9,
                fully_patched_pct: 90.0,
                urgent_pending: 1,
                urgent_past_sla: 0,
                awaiting_approval: 2,
                approved_not_installed: 1,
            }],
            compliance_total: Default::default(),
            uncounted_orgs: Vec::new(),
            compliance_by_os: vec![OsCompliance {
                os: "Windows Server 2022".into(),
                devices_total: 10,
                devices_within_sla: 9,
                within_sla_pct: 90.0,
                devices_fully_patched: 9,
                fully_patched_pct: 90.0,
                urgent_pending: 1,
                urgent_past_sla: 0,
                awaiting_approval: 2,
                approved_not_installed: 1,
            }],
            failures: vec![FailureGroup {
                patch_type: "OS",
                kb: Some("KB1".into()),
                name: "<img src=x onerror=alert(1)>".into(),
                severity: "Critical",
                severity_rank: 5,
                affected_devices: 4,
                device_names: vec!["web-01".into()],
                device_ids: vec![1],
                latest_failure: Some("2026-05-01 00:00 UTC".into()),
                latest_failure_ts: Some(1_777_000_000),
            }],
            severity_by_org: vec![OrgSeverity {
                organization: "Contoso".into(),
                counts: SeverityCounts {
                    critical: 1,
                    important: 2,
                    ..Default::default()
                },
            }],
            age_buckets: vec![
                AgeBucket {
                    label: "0-30 days".into(),
                    count: 2,
                },
                AgeBucket {
                    label: "181+ days".into(),
                    count: 1,
                },
            ],
            worst_devices: Default::default(),
            offline_backlog: Default::default(),
            time_to_install: Default::default(),
            first_seen: Default::default(),
            sla_policy: Default::default(),
            instance: "https://app.ninjarmm.com".into(),
            approvals: ApprovalBacklog {
                awaiting_approval: 2,
                approved_not_installed: 1,
                stuck_after_days: 30,
                stuck_patches: 1,
                stuck_devices_total: 1,
                stuck_devices: vec![StuckDevice {
                    device_id: 1,
                    device_name: "<b>web-01</b>".into(),
                    organization: "Contoso".into(),
                    patches: 1,
                    oldest_first_seen: Some("2025-11-02 00:00 UTC".into()),
                    oldest_first_seen_ts: Some(1_762_041_600),
                }],
            },
            devices_total: 10,
            devices_offline: 0,
            devices_unpatchable: 0,
            patch_families: PatchFamilies {
                os: true,
                software: true,
            },
            scope: Default::default(),
            changes: Default::default(),
            sla_aged_from_release: 0,
            generated_at: "2026-01-01 00:00:00 UTC".into(),
            data_fetched_at: "2026-01-01 00:00:00 UTC".into(),
            exploit_data: Default::default(),
        }
    }

    #[test]
    fn render_report_escapes_names_and_includes_every_section() {
        let html = render_report(&sample_result());
        // Hostile names are escaped, never emitted as live markup.
        assert!(html.contains("&lt;script&gt;"), "org name escaped");
        assert!(
            !html.contains("<script>alert"),
            "no unescaped script survives"
        );
        assert!(
            !html.contains("<img src=x"),
            "no unescaped patch-name markup survives"
        );
        // Every section is present.
        for heading in [
            "Compliance by organization",
            "Compliance by OS",
            "Pending patches by severity",
            "Pending patch age (counted from NinjaOne's release date for the patch or from when it was first seen, whichever is earlier)",
            "Worst devices",
            "Offline devices with a pending backlog",
            "First seen \u{2192} installed",
            "Top patch failures",
            "Devices needing reboot",
            "Changes since the previous run",
            "Approvals",
            "How these numbers are calculated",
        ] {
            assert!(html.contains(heading), "missing section: {heading}");
        }
        // The headline figures sit in the header; the bars carry their key.
        assert!(
            html.contains("<strong>Within SLA</strong>"),
            "headline figures"
        );
        assert!(html.contains("Within SLA 95% or more"), "bar legend");
        // Well-formed standalone document.
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.trim_end().ends_with("</html>"));
    }

    #[test]
    fn the_changes_section_lists_changes_escaped_with_their_caveats() {
        let mut result = sample_result();
        result.changes = RunChanges {
            previous_at: Some("2026-04-30 08:00:00 UTC".into()),
            tracks_pending: true,
            tracks_failed: true,
            newly_failed: 1,
            newly_failed_items: vec![crate::changes::ChangeItem {
                device_id: 3,
                device_name: "<b>srv03</b>".into(),
                patch_type: "SOFTWARE".into(),
                kb: None,
                name: "Chrome".into(),
                severity: "Important".into(),
                severity_rank: 4,
            }],
            ..Default::default()
        };
        let html = render_report(&result);
        assert!(html.contains(
            "Since 2026-04-30 08:00:00 UTC: 0 newly pending, 0 resolved, 1 newly failed."
        ));
        assert!(html.contains("Newly failed"));
        assert!(html.contains("&lt;b&gt;srv03"), "device names are escaped");
        assert!(html.contains("Resolved means no longer pending"));
    }

    /// Each group is capped on its own. Chained into one list and cut at a hundred, a
    /// busy patch day's newly pending rows pushed out every resolved and newly failed one.
    #[test]
    fn a_long_changes_group_never_hides_the_others() {
        let items = |prefix: &str, n: usize| -> Vec<crate::changes::ChangeItem> {
            (0..n)
                .map(|i| crate::changes::ChangeItem {
                    device_id: i as i64,
                    device_name: format!("{prefix}-{i}."),
                    patch_type: "OS".into(),
                    kb: Some("KB5040434".into()),
                    name: "Cumulative Update".into(),
                    severity: "Critical".into(),
                    severity_rank: 7,
                })
                .collect()
        };
        let mut result = sample_result();
        result.changes = RunChanges {
            previous_at: Some("2026-04-30 08:00:00 UTC".into()),
            tracks_pending: true,
            tracks_failed: true,
            new_pending: 150,
            resolved: 5,
            newly_failed: 5,
            new_pending_items: items("new", 150),
            resolved_items: items("resolved", 5),
            newly_failed_items: items("failed", 5),
            ..Default::default()
        };
        let html = render_report(&result);
        for i in 0..5 {
            assert!(html.contains(&format!("resolved-{i}.")), "resolved {i}");
            assert!(html.contains(&format!("failed-{i}.")), "failed {i}");
        }
        assert_eq!(html.matches("<td>new-").count(), MAX_TABLE_ROWS);
        assert!(html.contains("Newly pending: showing the first 100 of 150."));
        for whole in ["Resolved: showing", "Newly failed: showing"] {
            assert!(!html.contains(whole), "{whole}: a group listed in full");
        }

        // The lists stop at `CHANGE_LIST_LIMIT`; the note counts every change.
        result.changes.newly_failed = 1_234;
        result.changes.newly_failed_items = items("failed", 200);
        let html = render_report(&result);
        assert_eq!(html.matches("<td>failed-").count(), MAX_TABLE_ROWS);
        assert!(html.contains("Newly failed: showing the first 100 of 1234."));
        assert!(html.contains("resolved-4."));
    }

    #[test]
    fn render_report_handles_empty_result_without_panicking() {
        let empty = QueryResult {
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
            patch_families: PatchFamilies {
                os: true,
                software: true,
            },
            scope: Default::default(),
            changes: Default::default(),
            sla_aged_from_release: 0,
            generated_at: "2026-01-01 00:00:00 UTC".into(),
            data_fetched_at: "2026-01-01 00:00:00 UTC".into(),
            exploit_data: Default::default(),
        };
        let html = render_report(&empty);
        assert!(html.contains("No previous comparable run"));
        assert!(html.contains("No compliance data"));
        assert!(html.contains("No patch failures"));
    }
}
