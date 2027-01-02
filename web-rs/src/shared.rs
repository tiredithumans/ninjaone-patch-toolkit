//! Code both crates compile: the sentences every surface prints about what a
//! compliance figure means, and the small formulas behind them.
//!
//! `web-rs` has this as a module and `src-tauri` includes the same file through
//! `#[path]` in `rows/mod.rs`. So it uses **`std` only** — a dependency here would have
//! to be one of both crates, and the backend's cannot enter the WASM build — and takes
//! plain values, never a type of either crate. Each crate keeps thin adapters over its
//! own types (`rows::wording`, `app::util::compliance`).
//!
//! Its unit tests are the backend's, in `src-tauri/src/rows/tests.rs`.

use std::cmp::Ordering;
use std::collections::HashMap;

/// A count with thousands separators — `12300` → `12,300`.
pub fn group_thousands(n: usize) -> String {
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

/// A percentage rounded to one decimal **without ever rounding up to 100**.
///
/// A compliance report that prints "100%" for a fleet that is not fully compliant is
/// the one rounding error in this app that can send someone home: plain rounding
/// renders anything from 99.95% up as `100.0%`, so 1,999 of 2,000 devices patched
/// read as "done". Values below 100 are capped at 99.9, which understates by less
/// than a tenth of a point and never claims a clean fleet that isn't. Exactly 100.0
/// stays 100.
pub fn round_pct(pct: f64) -> f64 {
    if pct >= 100.0 {
        100.0
    } else {
        ((pct * 10.0).round() / 10.0).min(99.9)
    }
}

/// A percentage as text at one decimal, never rounded up to 100 ([`round_pct`]):
/// `87.5%`, `99.9%`, `100.0%`.
pub fn format_pct(pct: f64) -> String {
    format!("{:.1}%", round_pct(pct))
}

/// The operator-facing name of the patch families a result covers.
pub fn families_label(os: bool, software: bool) -> &'static str {
    match (os, software) {
        (true, true) => "OS and third-party patches",
        (true, false) => "OS patches only",
        (false, true) => "third-party patches only",
        // Not reachable from the UI (the Type facet is ALL/OS/SOFTWARE), but a
        // rollup over nothing must not silently read as a rollup over
        // everything.
        (false, false) => "no patch families",
    }
}

/// One sentence stating exactly which devices and which patches the fleet-health
/// rollups describe.
///
/// Every surface that shows a compliance number prints this beside it — the
/// Compliance tab, the HTML report header and the workbook's Compliance sheet — so
/// none of them can imply a scope the numbers don't have. Two things are invisible
/// in a bare percentage and both change what it means: offline devices are excluded
/// from the rollups entirely, and only the patch families the query fetched are in
/// them.
pub fn compliance_scope_note(
    devices_offline: usize,
    devices_unpatchable: usize,
    os: bool,
    software: bool,
) -> String {
    let excluded = excluded_clause(devices_offline, devices_unpatchable);
    let families = if os && software {
        String::new()
    } else {
        format!(", and counts {}", families_label(os, software))
    };
    format!("Compliance covers online Windows, macOS and Linux devices only{excluded}{families}.")
}

/// The parenthetical naming the devices the rollups left out, so the reader
/// can reconcile the compliance table's `Devices` column with `devices_total`:
/// `devices_total − offline − non-patchable` is the denominator. Empty when nothing
/// was excluded.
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

/// One headline figure: its label, value, an "n of N" detail and a one-line
/// definition. The Compliance tab draws these as tiles; the report prints them in
/// its header and the workbook on its About sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadlineFigure {
    pub label: &'static str,
    pub value: String,
    pub detail: String,
    pub definition: &'static str,
}

/// The fleet-wide numbers [`headline_figures`] words.
pub struct FleetTotals {
    pub devices_total: usize,
    pub devices_within_sla: usize,
    pub within_sla_pct: f64,
    pub devices_fully_patched: usize,
    pub fully_patched_pct: f64,
    pub urgent_pending: usize,
    pub urgent_past_sla: usize,
    pub devices_offline: usize,
    pub devices_unpatchable: usize,
}

/// The four headline figures for a result's fleet total.
///
/// A percentage over no counted device is "—", never the 100% an empty bucket
/// computes: an empty scope is not a compliant fleet.
pub fn headline_figures(total: &FleetTotals) -> [HeadlineFigure; 4] {
    let n = total.devices_total;
    let pct = |p: f64| {
        if n == 0 {
            "\u{2014}".to_string()
        } else {
            format_pct(p)
        }
    };
    let of = |k: usize| {
        if n == 0 {
            "no counted devices".to_string()
        } else {
            let devices = if n == 1 { "device" } else { "devices" };
            format!("{} of {} {devices}", group_thousands(k), group_thousands(n))
        }
    };
    let past = match total.urgent_past_sla {
        0 => "none past SLA".to_string(),
        k => format!("{} past SLA", group_thousands(k)),
    };
    let excluded = match (total.devices_offline, total.devices_unpatchable) {
        (0, 0) => "none".to_string(),
        (o, 0) => format!("{} offline", group_thousands(o)),
        (0, u) => format!("{} non-patchable", group_thousands(u)),
        (o, u) => format!(
            "{} offline, {} non-patchable",
            group_thousands(o),
            group_thousands(u)
        ),
    };
    [
        HeadlineFigure {
            label: "Within SLA",
            value: pct(total.within_sla_pct),
            detail: of(total.devices_within_sla),
            definition: "Devices with no pending patch past its severity's SLA window.",
        },
        HeadlineFigure {
            label: "Fully patched",
            value: pct(total.fully_patched_pct),
            detail: of(total.devices_fully_patched),
            definition: "Devices with no pending patch of any severity or age.",
        },
        HeadlineFigure {
            label: "Urgent pending",
            value: group_thousands(total.urgent_pending),
            detail: past,
            definition: "Critical, Important and Security patches not yet installed.",
        },
        HeadlineFigure {
            label: "Excluded devices",
            value: group_thousands(total.devices_offline + total.devices_unpatchable),
            detail: excluded,
            definition: "Offline, or not patchable by NinjaOne, so in no figure here.",
        },
    ]
}

/// What "first seen" means in a result: the earlier of NinjaOne's time and this app's
/// own record, `since` when that record has been kept, and how many pending records it
/// dated. `None` when no patch family is in the result.
pub fn first_seen_sentence(
    since: Option<&str>,
    from_app_record: usize,
    pending_records: usize,
) -> Option<String> {
    let since = since?;
    let dated = match from_app_record {
        0 => "every pending record here is dated by NinjaOne's time".to_string(),
        n => format!(
            "{} of {} pending records are dated by this app's record, because NinjaOne's \
             time on them is later",
            group_thousands(n),
            group_thousands(pending_records)
        ),
    };
    Some(format!(
        "The earlier of NinjaOne's record time and when this app first saw the patch pending \
         (this app's record began {since}); {dated}."
    ))
}

/// The "How these numbers are calculated" definitions, as (term, meaning), built from
/// the result's own policy, patch families and [`first_seen_sentence`] so they describe
/// the numbers beside them rather than today's Settings.
pub fn calculation_notes(
    sla_policy: &str,
    any_no_sla: bool,
    families: &str,
    first_seen: Option<String>,
) -> Vec<(&'static str, String)> {
    let no_sla = if any_no_sla {
        " A severity with No SLA is never past SLA, but its patches still count as pending."
    } else {
        ""
    };
    let first_seen = first_seen.unwrap_or_else(|| {
        "NinjaOne's record time (when it last collected the record).".to_string()
    });
    vec![
        (
            "Counted devices",
            "Online Windows, macOS and Linux devices in the selected scope. Offline devices are \
             left out because their patch records may be out of date, and devices NinjaOne \
             cannot patch (switches, printers, hypervisors, cloud monitors) have none, so \
             neither is counted as clean."
                .to_string(),
        ),
        (
            "Pending",
            format!(
                "A current patch record NinjaOne has not marked Installed or Rejected: awaiting \
                 approval, approved, failed, or with no status. Patch families counted: {}.",
                families
            ),
        ),
        (
            "Within SLA",
            "A counted device with no pending patch past its severity's SLA window.".to_string(),
        ),
        (
            "Fully patched",
            "A counted device with no pending patch at all, of any severity or age.".to_string(),
        ),
        (
            "Urgent",
            "Critical, Important and Security patches. NinjaOne grades most monthly security \
             updates Security rather than Critical or Important."
                .to_string(),
        ),
        (
            "Past SLA",
            format!(
                "Pending for longer than its severity's SLA window, counted from NinjaOne's release \
                 date for the patch or from when it was first seen, whichever is earlier; a patch with \
                 neither date counts as past SLA. SLA policy: {}.{no_sla}",
                sla_policy
            ),
        ),
        ("First seen", first_seen),
        (
            "Approval columns",
            "NinjaOne's own workflow status, across every severity: Awaiting Approval waits on \
             a person, Approved, Not Installed on the agent. A pending patch with neither status \
             is in neither column."
                .to_string(),
        ),
        (
            "All organizations",
            "Every counted device once, so its percentages are not the average of the \
             organization rows."
                .to_string(),
        ),
        (
            "Percentages",
            "To one decimal, and never rounded up to 100%: 99.96% shows as 99.9%.".to_string(),
        ),
    ]
}

/// What the detail rows' two reboot columns mean, for the About sheet's Definitions
/// block and the in-app chips' tooltips. Neither is a compliance figure, so they sit
/// outside [`calculation_notes`], which the Compliance tab prints.
pub const REBOOT_COLUMN_NOTES: [(&str, &str); 2] = [
    (
        "Device Reboot Pending",
        "NinjaOne reports a reboot waiting on the device now. It is the device's flag, set \
         after an install, so it does not say whether a pending patch will need one.",
    ),
    (
        "Reboot Expected",
        "NinjaOne's own answer for the patch when it gives one: Yes, Maybe or No. When it gives \
         none, Likely if the patch name marks a restart: a Linux kernel or core-library package, \
         a Windows cumulative, rollup, servicing-stack or feature update, or a macOS system \
         update. Blank means neither said anything, not that no reboot is needed.",
    ),
];

/// What the detail rows' two CVE columns mean, for the About sheet's Definitions
/// block and the in-app tooltips.
pub const CVE_COLUMN_NOTES: [(&str, &str); 2] = [
    (
        "CVEs",
        "How many CVEs Microsoft's Security Update Guide lists this Windows update's KB as \
         fixing. The updates it supersedes are not counted, since a device missing this one \
         usually has those. Blank when the KB is not in the exploit data: a third-party, macOS \
         or Linux patch, a non-security update, one older than the data, or exploit data off.",
    ),
    (
        "Exploited CVEs",
        "Those of its CVEs being exploited in the wild, per Microsoft's own exploited flag or \
         CISA's Known Exploited Vulnerabilities catalog. Blank when none are.",
    ),
];

/// What the Devices sheet's and the drill-down's vulnerability counts are.
pub const VULNERABILITY_COUNTS_NOTE: (&str, &str) = (
    "Vulnerabilities",
    "Open vulnerabilities NinjaOne's Vulnerability Management holds for the device, by \
     severity, from scanner data imported into NinjaOne. Blank for every device when no \
     device has any: a tenant that imports no scan data would otherwise read as a clean fleet.",
);

/// Printed under the worst-devices list wherever it is rendered.
pub const WORST_DEVICES_NOTE: &str = "Online Windows, macOS and Linux devices in scope, \
     ranked by pending patches past their severity's SLA (every severity that has one), then \
     by the most urgent backlog.";

/// Printed under the offline list: what the data can and cannot say about it.
pub const OFFLINE_BACKLOG_NOTE: &str = "Offline devices still listed with pending patches in \
     NinjaOne's current feed. These records were collected before the device went offline \
     and may be out of date, so the compliance figures exclude these devices. \"Latest Patch \
     Data Collected\" is the newest collection time on the device's records; \"Last \
     Contact\" is when its agent last checked in.";

/// How many organizations [`uncounted_orgs_note`] names before "and N more".
pub const UNCOUNTED_ORGS_LIMIT: usize = 10;

/// The line under the organization table naming the organizations with no row in
/// it — every device offline or not patchable — or `None` when there are none.
pub fn uncounted_orgs_note(orgs: &[String]) -> Option<String> {
    match orgs {
        [] => None,
        [one] => Some(format!(
            "{one} has no online, patchable device in scope, so it is not in the table."
        )),
        _ => {
            let shown = orgs[..orgs.len().min(UNCOUNTED_ORGS_LIMIT)].join(", ");
            let more = orgs.len().saturating_sub(UNCOUNTED_ORGS_LIMIT);
            let tail = if more > 0 {
                format!(", and {more} more")
            } else {
                String::new()
            };
            Some(format!(
                "{} organizations have no online, patchable device in scope, so they are not \
                 in the table: {shown}{tail}.",
                orgs.len()
            ))
        }
    }
}

/// The bands a Within SLA bar is coloured by, as (lower bound, legend label), best
/// first; a value falls in the first band whose bound it reaches.
pub const PCT_BANDS: [(f64, &str); 3] = [
    (95.0, "95% or more"),
    (80.0, "80% to under 95%"),
    (0.0, "under 80%"),
];

/// Which of [`PCT_BANDS`] a percentage falls in, as an index.
pub fn pct_band(pct: f64) -> usize {
    PCT_BANDS
        .iter()
        .position(|(bound, _)| pct >= *bound)
        .unwrap_or(PCT_BANDS.len() - 1)
}

/// A stable, version-free display name for a product group, from its members'
/// titles as `(title, row count)`.
///
/// NinjaOne's third-party feed folds the version into the title ("Google Chrome
/// 141.0.7390.55") and declares no product-name field, so the name has to be
/// derived: each title loses one trailing version token (see
/// [`strip_version_token`]), and the most common result wins, ties broken
/// case-insensitively then bytewise so the label does not depend on row order.
pub fn product_display_name<'a>(titles: impl IntoIterator<Item = (&'a str, usize)>) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (title, n) in titles {
        *counts.entry(strip_version_token(title)).or_default() += n;
    }
    counts
        .into_iter()
        .max_by(|(a, na), (b, nb)| na.cmp(nb).then_with(|| cmp_ci(b, a)).then_with(|| b.cmp(a)))
        .map(|(name, _)| name.to_string())
        .unwrap_or_default()
}

/// `title` without one trailing version token, trimmed: "Google Chrome
/// 141.0.7390.55" → "Google Chrome", "OpenSSL 3.0.16-1ubuntu1" → "OpenSSL".
///
/// A version token starts with a digit (after an optional `v`), contains a `.`, and
/// holds nothing but ASCII alphanumerics and `.-_+`. The dot is what keeps
/// "Microsoft Office 2016" and "Java 8 Update 451" whole — a bare number is as
/// likely to be part of the product's name as its version. A title that is nothing
/// but a version is returned as-is rather than emptied.
pub fn strip_version_token(title: &str) -> &str {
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

/// Case-insensitive (ASCII) ordering without a per-comparison allocation.
pub fn cmp_ci(a: &str, b: &str) -> Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

/// The median of an ascending slice: the middle value, or the mean of
/// the two middle values for an even count, and 0 when empty.
pub fn median(sorted: &[i64]) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        sorted[n / 2] as f64
    } else {
        (sorted[n / 2 - 1] as f64 + sorted[n / 2] as f64) / 2.0
    }
}

/// Nearest-rank percentile of an ascending slice (0 when empty): the smallest value
/// with at least `pct`% of the sample at or below it. No interpolation, so it is
/// always a value that was actually observed.
pub fn nearest_rank(sorted: &[i64], pct: usize) -> i64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (pct * sorted.len()).div_ceil(100).max(1);
    sorted[rank - 1]
}
