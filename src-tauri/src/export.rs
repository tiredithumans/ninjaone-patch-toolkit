use std::borrow::Borrow;
use std::io::Write;

use anyhow::{Context, Result};

use crate::changes::{ChangeRow, RunChanges};
use rust_xlsxwriter::{Color, ExcelDateTime, Format, Workbook, Worksheet};

use crate::model::{PatchRow, RebootExpected};
use crate::rows::{
    ApprovalBacklog, CVE_COLUMN_NOTES, ComplianceBucket, DeviceBacklog, DeviceBacklogList,
    DeviceSummary, FailureGroup, FirstSeenTracking, InstallLatency, OFFLINE_BACKLOG_NOTE,
    OsCompliance, PatchFamilies, QueryResult, QueryScope, REBOOT_COLUMN_NOTES, StuckDevice,
    TIME_TO_INSTALL_NOTE, TableCell, TableColumn, TimeToInstall, VULNERABILITY_COUNTS_NOTE,
    WORST_DEVICES_NOTE, calculation_notes, clamp_cell, headline_figures, uncounted_orgs_note,
    utc_text,
};
use crate::settings::SlaPolicy;

/// Data rows one worksheet can hold: Excel's 1,048,576-row limit less the header.
const MAX_SHEET_DATA_ROWS: usize = 1_048_575;

/// The Patches detail-sheet columns. Only the workbook renders this table, so it
/// lives here rather than on `PatchRow` — but it is declared the same way as the
/// shared ones so header and value stay a single declaration.
pub(crate) const DETAIL_COLUMNS: [TableColumn<PatchRow>; 18] = [
    ("Organization", |r| TableCell::text(&r.organization)),
    ("Location", |r| TableCell::opt_text(r.location.as_deref())),
    ("Device Role", |r| {
        TableCell::opt_text(r.device_role.as_deref())
    }),
    ("Device", |r| TableCell::text(&r.device_name)),
    ("OS", |r| TableCell::opt_text(r.os_name.as_deref())),
    ("Node Class", |r| {
        TableCell::opt_text(r.node_class.as_deref())
    }),
    ("Patch Type", |r| TableCell::text(r.patch_type)),
    ("KB", |r| TableCell::opt_text(r.kb.as_deref())),
    ("Patch", |r| TableCell::text(&r.name)),
    ("Severity", |r| TableCell::text(r.severity)),
    // Blank, not 0, when the KB is not in the exploit data: "no CVEs listed" and
    // "not looked up" are different answers (see the About sheet's Exploit data).
    ("CVEs", |r| {
        r.cve_count
            .map_or_else(|| TableCell::text(""), |n| TableCell::Count(n as usize))
    }),
    ("Exploited CVEs", |r| {
        TableCell::opt_text(r.exploited_cves.as_deref())
    }),
    ("Status", |r| TableCell::text(&r.status)),
    // The device's flag, not the patch's: a pending kernel update on a device with
    // nothing installed yet reads "No" here. Headed so it cannot be read as "this
    // patch needs no reboot", which is what "Needs Reboot" invited.
    ("Device Reboot Pending", |r| {
        TableCell::text(if r.needs_reboot { "Yes" } else { "No" })
    }),
    // "No" is only ever NinjaOne's own answer; blank is no signal, never "No".
    ("Reboot Expected", |r| {
        TableCell::text(match r.reboot_expected {
            RebootExpected::Yes => "Yes",
            RebootExpected::Maybe => "Maybe",
            RebootExpected::No => "No",
            RebootExpected::Likely => "Likely",
            RebootExpected::None => "",
        })
    }),
    // The flag the compliance sheets' scope note talks about. `PatchRow` has
    // carried it all along and the in-app table draws an "offline" chip from it,
    // but the workbook dropped it — so a sheet asserting "N offline devices
    // excluded" gave the reader no way to tell which rows those were, and no way
    // to reproduce the compliance denominator by hand.
    ("Offline", |r| {
        TableCell::text(if r.offline { "Yes" } else { "No" })
    }),
    // The instants, not the row's formatted text, so the workbook writes real
    // date-times — sortable and filterable as dates in Excel.
    ("First Seen", |r| TableCell::DateTime(r.first_seen_ts)),
    ("Installed Date", |r| TableCell::DateTime(r.installed_ts)),
];

// Column widths, positionally paired with each sheet's column table. Tying every
// array's length to `COLUMNS.len()` makes a new column without a width a compile
// error — previously the widths were an unchecked `&[f64]` literal passed inline,
// so a column added at one site and not the other silently misaligned the sheet.
const DETAIL_WIDTHS: [f64; DETAIL_COLUMNS.len()] = [
    24.0, 18.0, 18.0, 22.0, 26.0, 18.0, 11.0, 12.0, 40.0, 11.0, 7.0, 30.0, 11.0, 13.0, 13.0, 9.0,
    20.0, 20.0,
];
const SUMMARY_WIDTHS: [f64; ComplianceBucket::COLUMNS.len()] =
    [28.0, 10.0, 12.0, 14.0, 14.0, 16.0, 16.0, 17.0, 18.0, 22.0];
const OS_SUMMARY_WIDTHS: [f64; OsCompliance::COLUMNS.len()] =
    [28.0, 10.0, 12.0, 14.0, 14.0, 16.0, 16.0, 17.0, 18.0, 22.0];
const STUCK_WIDTHS: [f64; StuckDevice::COLUMNS.len()] = [26.0, 24.0, 22.0, 20.0];
const REBOOT_WIDTHS: [f64; DeviceSummary::COLUMNS.len()] =
    [24.0, 18.0, 18.0, 22.0, 26.0, 14.0, 30.0];
const FAILURE_WIDTHS: [f64; FailureGroup::COLUMNS.len()] =
    [11.0, 11.0, 12.0, 40.0, 16.0, 20.0, 60.0];
const WORST_WIDTHS: [f64; DeviceBacklog::WORST_COLUMNS.len()] =
    [24.0, 22.0, 26.0, 10.0, 15.0, 20.0, 40.0];
const OFFLINE_WIDTHS: [f64; DeviceBacklog::OFFLINE_COLUMNS.len()] =
    [24.0, 22.0, 26.0, 26.0, 18.0, 15.0, 10.0, 40.0];
const INSTALL_TIME_WIDTHS: [f64; InstallLatency::COLUMNS.len()] = [14.0, 28.0, 17.0, 34.0, 20.0];
const DEVICE_WIDTHS: [f64; DeviceSummary::DEVICE_COLUMNS.len()] = [
    24.0, 18.0, 18.0, 22.0, 26.0, 8.0, 24.0, 11.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0,
    10.0, 16.0, 13.0, 13.0, 30.0, 18.0, 12.0, 12.0, 12.0, 12.0,
];

/// The one number format every date-time cell is written with. The values are UTC
/// (NinjaOne's timestamps are epoch seconds, and the app's clocks are formatted in
/// UTC); the About sheet says so, since a date cell cannot carry a zone.
const DATE_TIME_FORMAT: &str = "yyyy-mm-dd hh:mm";

/// Column widths for the About sheet's label/value pair.
const ABOUT_WIDTHS: [f64; 2] = [24.0, 64.0];

const CHANGE_WIDTHS: [f64; ChangeRow::COLUMNS.len()] = [16.0, 24.0, 12.0, 14.0, 60.0, 12.0];

/// What the workbook's numbers describe and when they were taken.
///
/// Until this existed the workbook carried **no** timestamp at all — the only stamp
/// was in the suggested file name, which survives exactly one rename. Both clocks
/// are here because they differ: `generated_at` is when the join and rollups ran,
/// while `data_fetched_at` is when the underlying fleet data last came from
/// NinjaOne, and a re-filter recomputes over a warm cache without a round trip. The
/// in-app UI already says "patch data as of …" for this reason; a shared workbook
/// needs it more, not less.
pub struct WorkbookMeta<'a> {
    pub generated_at: &'a str,
    pub data_fetched_at: &'a str,
    pub devices_total: usize,
    pub devices_offline: usize,
    pub devices_unpatchable: usize,
    /// The facets the query ran under. Its `Patch type` entry is where the patch
    /// families are stated — they are not a separate row, because the Type facet and
    /// the rollups' family scope are the same value and two adjacent rows saying it
    /// twice read as two different things.
    pub scope: &'a QueryScope,
    /// The sentence `rows::compliance_scope_note` builds.
    pub scope_note: &'a str,
    /// What changed since the previous comparable run; the Changes sheet.
    pub changes: &'a RunChanges,
    /// The NinjaOne instance the data came from.
    pub instance: &'a str,
    /// The SLA policy the aging figures were computed under — the result's, not
    /// whatever Settings holds at export time.
    pub sla_policy: &'a SlaPolicy,
    /// The fleet total: the Compliance sheet's last row and the About sheet's
    /// headline figures.
    pub compliance_total: &'a ComplianceBucket,
    /// Organizations with no row on the Compliance sheet, named under it.
    pub uncounted_orgs: &'a [String],
    /// What "first seen" means in these numbers, for the Definitions block.
    pub first_seen: &'a FirstSeenTracking,
    /// The patch families the rollups cover, for the Definitions block.
    pub patch_families: PatchFamilies,
    /// Where the CVE columns came from, or why they are blank
    /// (`ExploitDataStatus::sentence`).
    pub exploit_data: &'a str,
}

/// The per-device and install-time aggregates, each written to its own sheet.
pub struct BacklogSheets<'a> {
    pub worst_devices: &'a DeviceBacklogList,
    pub offline_backlog: &'a DeviceBacklogList,
    pub time_to_install: &'a TimeToInstall,
}

fn header_format() -> Format {
    Format::new()
        .set_bold()
        .set_font_color(Color::White)
        .set_background_color(Color::RGB(0x1F2A37))
}

/// Writes a workbook with a Patches detail sheet (one row per device×patch), a
/// Compliance summary sheet, a Compliance by OS sheet, a Devices sheet (one row per
/// in-scope device), a Needs Reboot sheet for the devices flagged for reboot, a
/// Patch Failures sheet rolling up FAILED installs, a Stuck Approvals sheet (devices
/// whose approved patches are not installing), Worst Devices / Offline Backlog /
/// Time to Install sheets from [`BacklogSheets`], a Changes sheet when there is a
/// previous comparable run to compare against, and an About sheet carrying the
/// provenance in [`WorkbookMeta`]. Data sheets with no rows are omitted; Patches and
/// About are always written. Detail rows past one sheet's capacity continue on
/// `Patches (2)`, `Patches (3)`, … Every date-time is a real Excel date-time in UTC.
///
/// Written to `out` rather than to a path, so the caller decides how the file is
/// opened — the export command creates it owner-only before the first byte.
#[allow(clippy::too_many_arguments)]
fn write_workbook<W: Write + Send>(
    out: W,
    rows: &[PatchRow],
    compliance: &[ComplianceBucket],
    compliance_by_os: &[OsCompliance],
    devices: &[DeviceSummary],
    failures: &[FailureGroup],
    backlogs: &BacklogSheets<'_>,
    approvals: &ApprovalBacklog,
    meta: &WorkbookMeta<'_>,
) -> Result<()> {
    write_workbook_split(
        out,
        rows,
        compliance,
        compliance_by_os,
        devices,
        failures,
        backlogs,
        approvals,
        meta,
        MAX_SHEET_DATA_ROWS,
    )
}

/// [`write_workbook`] for a query result: the one mapping from a `QueryResult`'s
/// fields onto the sheets and the About block, shared by the export command and its
/// test so the two cannot drift (the test used to re-type it).
pub fn write_result_workbook<W: Write + Send>(out: W, result: &QueryResult) -> Result<()> {
    let scope_note = crate::rows::compliance_scope_note(
        result.devices_offline,
        result.devices_unpatchable,
        result.patch_families,
    );
    write_workbook(
        out,
        &result.rows,
        &result.compliance,
        &result.compliance_by_os,
        &result.devices,
        &result.failures,
        &BacklogSheets {
            worst_devices: &result.worst_devices,
            offline_backlog: &result.offline_backlog,
            time_to_install: &result.time_to_install,
        },
        &result.approvals,
        &WorkbookMeta {
            generated_at: &result.generated_at,
            data_fetched_at: &result.data_fetched_at,
            devices_total: result.devices_total,
            devices_offline: result.devices_offline,
            devices_unpatchable: result.devices_unpatchable,
            scope: &result.scope,
            scope_note: &scope_note,
            changes: &result.changes,
            instance: &result.instance,
            sla_policy: &result.sla_policy,
            compliance_total: &result.compliance_total,
            uncounted_orgs: &result.uncounted_orgs,
            first_seen: &result.first_seen,
            patch_families: result.patch_families,
            exploit_data: &result.exploit_data.sentence,
        },
    )
}

/// [`write_workbook`] with the per-sheet detail-row limit injected, so the split
/// is testable without writing a million rows.
#[allow(clippy::too_many_arguments)]
fn write_workbook_split<W: Write + Send>(
    out: W,
    rows: &[PatchRow],
    compliance: &[ComplianceBucket],
    compliance_by_os: &[OsCompliance],
    devices: &[DeviceSummary],
    failures: &[FailureGroup],
    backlogs: &BacklogSheets<'_>,
    approvals: &ApprovalBacklog,
    meta: &WorkbookMeta<'_>,
    rows_per_sheet: usize,
) -> Result<()> {
    let mut workbook = Workbook::new();
    let header = header_format();

    // The detail sheet is always written (even empty) so the workbook always opens
    // on the table the operator asked for. It and the Devices sheet carry an
    // autofilter, being the two meant to be sliced by hand.
    //
    // Past Excel's row limit the rows continue on "Patches (2)", "Patches (3)", …
    // rather than failing the export: a whole-fleet third-party feed can run to
    // seven figures, and the rows past the limit are as real as the ones before it.
    //
    // The sheets with a row per patch or per device — these, Devices and Needs
    // Reboot — stream: a low-memory worksheet flushes each row to a temp file once
    // the next one starts, instead of holding every cell until `save`. The others
    // have a row per organization, OS or failing patch, or a capped list. Low memory
    // rather than constant: it keeps the shared string table, so a device name
    // repeated on every one of its patch rows is stored once, not inlined each time.
    // Its one rule is that rows are written in ascending order, which `fill_sheet`
    // does, and a footnote under the data (`write_footnotes`) keeps.
    let mut chunks = rows.chunks(rows_per_sheet.max(1));
    fill_sheet(
        workbook.add_worksheet_with_low_memory()?,
        &header,
        "Patches",
        &DETAIL_COLUMNS,
        &DETAIL_WIDTHS,
        chunks.next().unwrap_or_default(),
        true,
    )?;
    for (i, chunk) in chunks.enumerate() {
        fill_sheet(
            workbook.add_worksheet_with_low_memory()?,
            &header,
            &format!("Patches ({})", i + 2),
            &DETAIL_COLUMNS,
            &DETAIL_WIDTHS,
            chunk,
            true,
        )?;
    }
    if !compliance.is_empty() {
        // The fleet total closes the sheet as an "All organizations" row once there
        // are two organizations to total — device-weighted, so it is not the mean of
        // the rows above it.
        let with_total: Vec<ComplianceBucket>;
        let rows: &[ComplianceBucket] = if compliance.len() >= 2 {
            with_total = compliance
                .iter()
                .chain(std::iter::once(meta.compliance_total))
                .cloned()
                .collect();
            &with_total
        } else {
            compliance
        };
        write_sheet(
            &mut workbook,
            &header,
            "Compliance",
            &ComplianceBucket::COLUMNS,
            &SUMMARY_WIDTHS,
            rows,
            false,
        )?;
        // Stated on the sheet itself: a workbook outlives the session it came from,
        // and a bare "Within SLA %" column says nothing about which devices and
        // which patch families produced it — or which organizations it left out.
        let uncounted = uncounted_orgs_note(meta.uncounted_orgs);
        let notes: Vec<&str> = [
            Some(meta.scope_note),
            uncounted.as_deref(),
            Some(DEFINITIONS_NOTE),
        ]
        .into_iter()
        .flatten()
        .collect();
        write_footnotes(&mut workbook, rows.len(), &notes)?;
    }
    if !compliance_by_os.is_empty() {
        write_sheet(
            &mut workbook,
            &header,
            "Compliance by OS",
            &OsCompliance::COLUMNS,
            &OS_SUMMARY_WIDTHS,
            compliance_by_os,
            false,
        )?;
        write_footnotes(
            &mut workbook,
            compliance_by_os.len(),
            &[meta.scope_note, DEFINITIONS_NOTE],
        )?;
    }
    if !devices.is_empty() {
        // Every in-scope device, the excluded ones included and labelled: the scope
        // note says "N offline and M non-patchable devices excluded", and this is
        // the sheet that lets a reader find them by name. Their count cells are
        // blank rather than zero (see `DeviceSummary::DEVICE_COLUMNS`).
        fill_sheet(
            workbook.add_worksheet_with_low_memory()?,
            &header,
            "Devices",
            &DeviceSummary::DEVICE_COLUMNS,
            &DEVICE_WIDTHS,
            devices,
            true,
        )?;
        write_footnotes(
            &mut workbook,
            devices.len(),
            &[meta.scope_note, FAILED_INSTALLS_NOTE],
        )?;
    }
    let reboot: Vec<&DeviceSummary> = devices.iter().filter(|d| d.needs_reboot).collect();
    if !reboot.is_empty() {
        fill_sheet(
            workbook.add_worksheet_with_low_memory()?,
            &header,
            "Needs Reboot",
            &DeviceSummary::COLUMNS,
            &REBOOT_WIDTHS,
            &reboot,
            false,
        )?;
    }
    if !failures.is_empty() {
        write_sheet(
            &mut workbook,
            &header,
            "Patch Failures",
            &FailureGroup::COLUMNS,
            &FAILURE_WIDTHS,
            failures,
            false,
        )?;
    }
    if !approvals.stuck_devices.is_empty() {
        write_sheet(
            &mut workbook,
            &header,
            "Stuck Approvals",
            &StuckDevice::COLUMNS,
            &STUCK_WIDTHS,
            &approvals.stuck_devices,
            false,
        )?;
        // The threshold is not recoverable from the rows, and "stuck" means nothing
        // without it.
        write_footnotes(
            &mut workbook,
            approvals.stuck_devices.len(),
            &[&format!(
                "Approved patches still not installed more than {} days after NinjaOne \
                 first reported them ({} patches on {} devices; {} approved and {} \
                 awaiting approval fleet-wide). Usually a sign the agent is not applying \
                 patches. {}",
                approvals.stuck_after_days,
                approvals.stuck_patches,
                approvals.stuck_devices_total,
                approvals.approved_not_installed,
                approvals.awaiting_approval,
                meta.scope_note,
            )],
        )?;
    }
    let sla_line = format!("SLA policy: {}.", meta.sla_policy.describe());
    for (name, columns, widths, list, note) in [
        (
            "Worst Devices",
            &DeviceBacklog::WORST_COLUMNS[..],
            &WORST_WIDTHS[..],
            backlogs.worst_devices,
            WORST_DEVICES_NOTE,
        ),
        (
            "Offline Backlog",
            &DeviceBacklog::OFFLINE_COLUMNS,
            &OFFLINE_WIDTHS,
            backlogs.offline_backlog,
            OFFLINE_BACKLOG_NOTE,
        ),
    ] {
        if list.devices.is_empty() {
            continue;
        }
        write_sheet(
            &mut workbook,
            &header,
            name,
            columns,
            widths,
            &list.devices,
            false,
        )?;
        write_footnotes(
            &mut workbook,
            list.devices.len(),
            &[&list_count(list), note, &sla_line],
        )?;
    }
    let install_rows: Vec<InstallLatency> = backlogs
        .time_to_install
        .table_rows()
        .into_iter()
        .cloned()
        .collect();
    if !install_rows.is_empty() {
        write_sheet(
            &mut workbook,
            &header,
            "Time to Install",
            &InstallLatency::COLUMNS,
            &INSTALL_TIME_WIDTHS,
            &install_rows,
            false,
        )?;
        write_footnotes(&mut workbook, install_rows.len(), &[TIME_TO_INSTALL_NOTE])?;
    }

    // Written whenever there is a baseline, even with nothing in it: "nothing
    // changed since Tuesday" is an answer. With no baseline there is nothing to
    // tabulate, and a sheet of headers would read as that same answer.
    if meta.changes.previous_at.is_some() {
        write_changes_sheet(&mut workbook, &header, meta.changes)?;
    }

    // Last, so the workbook still opens on the detail table the operator asked for
    // (Excel activates the first sheet), and so the provenance sits outside every
    // data range rather than trailing a sheet someone will sort or filter.
    write_about_sheet(&mut workbook, &header, meta, backlogs, rows.len())?;

    workbook.save_to_writer(out).context("save workbook")?;
    Ok(())
}

/// The Devices sheet's second footnote. The column is the one per-device number
/// that depends on the Status selection, so it says when it is blank and why.
const FAILED_INSTALLS_NOTE: &str = "Failed Installs counts FAILED install-history records in \
     the lookback window, and is blank when the query did not include the Failed status.";

/// Under both compliance sheets: the definitions are on About, not repeated per sheet.
const DEFINITIONS_NOTE: &str =
    "What each figure means: see the Definitions block on the About sheet.";

/// The About sheet's statement of the zone every date cell is in. A date-time cell
/// has no zone of its own, and a reader in UTC−8 would otherwise take a 09:15
/// first-seen stamp as local morning.
const TIME_ZONE_NOTE: &str = "UTC — every date and time in this workbook";

/// Writes the About sheet: a label/value list recording when the numbers were
/// computed, when the data behind them was fetched, and what population they cover.
fn write_about_sheet(
    workbook: &mut Workbook,
    header: &Format,
    meta: &WorkbookMeta<'_>,
    backlogs: &BacklogSheets<'_>,
    detail_rows: usize,
) -> Result<()> {
    let date = date_time_format();
    let sla_policy = meta.sla_policy.describe();
    // A missing Time to Install sheet is otherwise indistinguishable from one a
    // renderer dropped; say why it is absent.
    let time_to_install = backlogs
        .time_to_install
        .empty_reason()
        .unwrap_or("See the Time to Install sheet.");
    let sheet = workbook.add_worksheet();
    sheet.set_name("About").context("name sheet")?;
    sheet
        .write_string_with_format(0, 0, "Field", header)
        .context("write header")?;
    sheet
        .write_string_with_format(0, 1, "Value", header)
        .context("write header")?;

    // The two clocks as date cells like every other date in the workbook. They
    // arrive as the app's formatted UTC text, so they are parsed back; a value that
    // does not parse is written as the text it was rather than dropped.
    // Every text cell below goes through `write_text`, which cuts it to Excel's cell
    // limit: the exploit-data sentence quotes the feeds, the scope note names
    // organizations, and one oversized string used to fail the whole workbook.
    let mut row = 0u32;
    for (label, clock) in [
        ("Generated", meta.generated_at),
        ("Patch data fetched", meta.data_fetched_at),
    ] {
        row += 1;
        write_text(sheet, row, 0, label)?;
        match clock_timestamp(clock).and_then(excel_date_time) {
            Some(when) => {
                sheet.write_datetime_with_format(row, 1, &when, &date)?;
            }
            None => write_text(sheet, row, 1, clock)?,
        }
    }
    row += 1;
    write_text(sheet, row, 0, "Time zone")?;
    write_text(sheet, row, 1, TIME_ZONE_NOTE)?;
    for (label, value) in [
        ("NinjaOne instance", meta.instance),
        ("App version", APP_VERSION),
        ("SLA policy", sla_policy.as_str()),
        ("Exploit data", meta.exploit_data),
    ] {
        row += 1;
        write_text(sheet, row, 0, label)?;
        write_text(sheet, row, 1, value)?;
    }
    for (label, value) in [
        ("Devices in scope", meta.devices_total),
        ("Offline devices", meta.devices_offline),
        ("Non-patchable devices", meta.devices_unpatchable),
        ("Detail rows", detail_rows),
    ] {
        row += 1;
        write_text(sheet, row, 0, label)?;
        sheet.write_number(row, 1, value as f64)?;
    }
    row += 1;
    write_text(sheet, row, 0, "First seen \u{2192} installed")?;
    write_text(sheet, row, 1, time_to_install)?;

    // The facets, under their own banded headings. Without them two workbooks off
    // the same fleet — one scoped to a single org and CRITICAL-only, one unfiltered —
    // are indistinguishable once saved, and every number in both is a different
    // population. Two headings, because the two tiers reach different sheets: the
    // device scope and patch type narrow every sheet, but Status/Severity/Search and
    // the date windows narrow only the detail rows. The in-app Compliance tab says
    // so; a workbook that listed "Severity: CRITICAL" beside the Compliance sheet
    // without it read as a critical-only backlog.
    // The headline figures, as the Compliance tab shows them, so a reader of the
    // file sees the answer before the provenance.
    row += 2;
    sheet
        .write_string_with_format(row, 0, "Headline", header)
        .context("write header")?;
    sheet
        .write_string_with_format(row, 1, "Value", header)
        .context("write header")?;
    for figure in headline_figures(
        meta.compliance_total,
        meta.devices_offline,
        meta.devices_unpatchable,
    ) {
        row += 1;
        write_text(sheet, row, 0, figure.label)?;
        write_text(
            sheet,
            row,
            1,
            format!("{} ({})", figure.value, figure.detail),
        )?;
    }

    for (heading, facets) in [
        ("Filters (every sheet)", &meta.scope.facets),
        (
            "Patch filters (Patches, Patch Failures and Time to Install sheets only)",
            &meta.scope.patch_facets,
        ),
    ] {
        row += 2;
        sheet
            .write_string_with_format(row, 0, heading, header)
            .context("write header")?;
        sheet
            .write_string_with_format(row, 1, "Value", header)
            .context("write header")?;
        for (label, value) in facets {
            row += 1;
            write_text(sheet, row, 0, *label)?;
            // Operator-chosen names and free text (a long org list, a pasted
            // search) — clamped like every other free-text cell.
            write_text(sheet, row, 1, value.as_str())?;
        }
    }

    // What every figure means, from the result's own policy, families and
    // first-seen record — the same definitions the app and the report print.
    row += 2;
    sheet
        .write_string_with_format(row, 0, "Definitions", header)
        .context("write header")?;
    sheet
        .write_string_with_format(row, 1, "Meaning", header)
        .context("write header")?;
    for (term, meaning) in calculation_notes(meta.sla_policy, meta.patch_families, meta.first_seen)
    {
        row += 1;
        write_text(sheet, row, 0, term)?;
        write_text(sheet, row, 1, meaning)?;
    }
    // The Patches sheet has no footnotes of its own; its reboot, CVE and
    // vulnerability columns are defined here with the rest.
    for &(term, meaning) in REBOOT_COLUMN_NOTES
        .iter()
        .chain(&CVE_COLUMN_NOTES)
        .chain([&VULNERABILITY_COUNTS_NOTE])
    {
        row += 1;
        write_text(sheet, row, 0, term)?;
        write_text(sheet, row, 1, meaning)?;
    }

    write_text(sheet, row + 2, 0, meta.scope_note)?;
    apply_widths(sheet, &ABOUT_WIDTHS)?;
    Ok(())
}

/// Writes `text` as a string cell cut to Excel's 32,767-character limit
/// ([`clamp_cell`]). `write_string` refuses a longer string outright, and that one
/// refusal failed the whole workbook: a note naming every uncounted organization, or
/// an exploit-data sentence quoting a feed's text, was enough.
fn write_text(sheet: &mut Worksheet, row: u32, col: u16, text: impl Into<String>) -> Result<()> {
    sheet.write_string(row, col, clamp_cell(text.into()))?;
    Ok(())
}

/// The Changes sheet: every listed change through the shared columns, then the
/// headline and its caveats under the data, where the other sheets put their notes.
fn write_changes_sheet(
    workbook: &mut Workbook,
    header: &Format,
    changes: &RunChanges,
) -> Result<()> {
    let rows = changes.table_rows();
    write_sheet(
        workbook,
        header,
        "Changes",
        &ChangeRow::COLUMNS,
        &CHANGE_WIDTHS,
        &rows,
        false,
    )?;
    let last = workbook.worksheets().len() - 1;
    let sheet = workbook.worksheet_from_index(last)?;
    let lines = std::iter::once(changes.headline()).chain(changes.notes());
    for (i, line) in lines.enumerate() {
        write_text(sheet, (rows.len() + 2 + i) as u32, 0, line).context("write changes note")?;
    }
    Ok(())
}

fn date_time_format() -> Format {
    Format::new().set_num_format(DATE_TIME_FORMAT)
}

/// A Unix-seconds instant as an Excel date-time, or `None` outside the years Excel
/// can represent (1900–9999). A NinjaOne timestamp never is, but a corrupt one must
/// degrade to a text cell rather than fail the whole export.
fn excel_date_time(ts: i64) -> Option<ExcelDateTime> {
    ExcelDateTime::from_timestamp(ts).ok()
}

/// Reads back one of the app's clock stamps (`2026-05-02 09:15:00 UTC`, the format
/// `assemble_result` writes) as Unix seconds.
pub(crate) fn clock_timestamp(clock: &str) -> Option<i64> {
    let at = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S UTC", clock).ok()?;
    jiff::tz::TimeZone::UTC
        .to_timestamp(at)
        .ok()
        .map(jiff::Timestamp::as_second)
}

/// Writes one cell. A date-time goes in as a real Excel date-time with
/// [`DATE_TIME_FORMAT`], so it sorts and filters as a date rather than as text;
/// `None` leaves the cell empty; an instant Excel cannot hold falls back to its
/// text spelling.
fn write_cell(
    sheet: &mut Worksheet,
    row: u32,
    col: u16,
    cell: TableCell,
    date: &Format,
) -> Result<()> {
    match cell {
        // By value: the accessor already allocated this String, and a reference
        // only made the writer clone it again.
        TableCell::Text(s) => sheet.write_string(row, col, clamp_cell(s))?,
        TableCell::Count(n) => sheet.write_number(row, col, n as f64)?,
        TableCell::Number(n) => sheet.write_number(row, col, n)?,
        TableCell::DateTime(None) => sheet,
        TableCell::DateTime(Some(ts)) => match excel_date_time(ts) {
            Some(when) => sheet.write_datetime_with_format(row, col, &when, date)?,
            None => sheet.write_string(row, col, utc_text(ts).unwrap_or_default())?,
        },
    };
    Ok(())
}

/// Writes note lines one blank row under the last data row of the sheet just
/// added. Takes the row count rather than the sheet so it can run after
/// [`write_sheet`] has handed the worksheet back to the workbook. Below the data
/// and in order, so a low-memory sheet takes them too.
fn write_footnotes(workbook: &mut Workbook, data_rows: usize, notes: &[&str]) -> Result<()> {
    let last = workbook.worksheets().len() - 1;
    let sheet = workbook.worksheet_from_index(last)?;
    for (i, note) in notes.iter().enumerate() {
        write_text(sheet, (data_rows + 2 + i) as u32, 0, *note).context("write sheet note")?;
    }
    Ok(())
}

/// "Top 25 of 140 devices." — the lists are capped, and a capped list that doesn't
/// say so reads as complete.
fn list_count(list: &DeviceBacklogList) -> String {
    if list.devices_total > list.devices.len() {
        format!(
            "Top {} of {} devices.",
            list.devices.len(),
            list.devices_total
        )
    } else {
        let n = list.devices_total;
        format!("{n} {}.", if n == 1 { "device" } else { "devices" })
    }
}

/// The version of the app that wrote the export, for the provenance block.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Writes one sheet from a column table: headers, then every row's cells through
/// the same accessors that produced those headers.
///
/// One function for every data sheet. They were five near-identical bodies, each
/// re-deriving the header loop, the per-cell writes and the width application by
/// hand — which is exactly how the failures table came to be headed one way in the
/// workbook and another in the report. `R: Borrow<T>` so a filtered subset (the
/// reboot list) is written from references rather than cloned out.
fn write_sheet<T, R: Borrow<T>>(
    workbook: &mut Workbook,
    header: &Format,
    name: &str,
    columns: &[TableColumn<T>],
    widths: &[f64],
    rows: &[R],
    autofilter: bool,
) -> Result<()> {
    fill_sheet(
        workbook.add_worksheet(),
        header,
        name,
        columns,
        widths,
        rows,
        autofilter,
    )
}

/// The body of [`write_sheet`] on a sheet the caller has already added, so the
/// detail sheets can pass a low-memory one. Writes strictly row by row, header
/// first, which is what a low-memory sheet requires.
fn fill_sheet<T, R: Borrow<T>>(
    sheet: &mut Worksheet,
    header: &Format,
    name: &str,
    columns: &[TableColumn<T>],
    widths: &[f64],
    rows: &[R],
    autofilter: bool,
) -> Result<()> {
    let date = date_time_format();
    sheet.set_name(name).context("name sheet")?;

    for (col, (title, _)) in columns.iter().enumerate() {
        sheet
            .write_string_with_format(0, col as u16, *title, header)
            .context("write header")?;
    }

    for (i, item) in rows.iter().enumerate() {
        let row = (i + 1) as u32;
        for (col, (_, value)) in columns.iter().enumerate() {
            write_cell(sheet, row, col as u16, value(item.borrow()), &date)?;
        }
    }

    sheet.set_freeze_panes(1, 0).context("freeze header")?;
    if autofilter {
        let last_row = rows.len() as u32; // header row 0 + data rows
        sheet
            .autofilter(0, 0, last_row.max(1), (columns.len() - 1) as u16)
            .context("autofilter")?;
    }
    apply_widths(sheet, widths)?;
    Ok(())
}

fn apply_widths(sheet: &mut Worksheet, widths: &[f64]) -> Result<()> {
    for (col, w) in widths.iter().enumerate() {
        sheet
            .set_column_width(col as u16, *w)
            .context("set column width")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Stand-in for the scope sentence the command builds from the cached result.
    const NOTE: &str = "Compliance covers online devices only.";
    use super::*;
    use calamine::DataType as _;

    /// The file a test workbook is written to; the export command opens its own.
    fn create(path: &std::path::Path) -> std::fs::File {
        std::fs::File::create(path).expect("create the workbook file")
    }

    /// The provenance block the command fills from the cached `QueryResult`. The two
    /// clocks differ on purpose here — a re-filter recomputes over a warm cache, so
    /// the About sheet has to show both rather than implying one.
    static SCOPE: std::sync::OnceLock<QueryScope> = std::sync::OnceLock::new();

    fn meta() -> WorkbookMeta<'static> {
        WorkbookMeta {
            generated_at: "2026-05-02 09:15:00 UTC",
            data_fetched_at: "2026-05-02 08:40:00 UTC",
            devices_total: 2,
            devices_offline: 1,
            devices_unpatchable: 1,
            scope: SCOPE.get_or_init(|| QueryScope {
                facets: vec![
                    ("Organizations", "Contoso".to_string()),
                    ("Patch type", "OS and third-party patches".to_string()),
                ],
                patch_facets: vec![
                    ("Status", "Pending, Failed".to_string()),
                    ("Severity", "CRITICAL".to_string()),
                ],
                ..Default::default()
            }),
            scope_note: NOTE,
            changes: CHANGES.get_or_init(RunChanges::default),
            instance: "https://eu.ninjarmm.com",
            sla_policy: &SLA,
            compliance_total: TOTAL.get_or_init(|| ComplianceBucket {
                organization: ComplianceBucket::TOTAL_LABEL.into(),
                devices_total: 8,
                devices_within_sla: 7,
                within_sla_pct: 87.5,
                devices_fully_patched: 5,
                fully_patched_pct: 62.5,
                urgent_pending: 3,
                urgent_past_sla: 1,
                awaiting_approval: 4,
                approved_not_installed: 2,
            }),
            uncounted_orgs: &[],
            first_seen: FIRST_SEEN.get_or_init(|| FirstSeenTracking {
                since: Some("2026-04-01 00:00 UTC".into()),
                since_ts: Some(1_775_001_600),
                pending_records: 9,
                from_app_record: 2,
            }),
            patch_families: PatchFamilies {
                os: true,
                software: true,
            },
            exploit_data: "CVEs and exploited marks for Windows updates come from test data.",
        }
    }

    static TOTAL: std::sync::OnceLock<ComplianceBucket> = std::sync::OnceLock::new();
    static FIRST_SEEN: std::sync::OnceLock<FirstSeenTracking> = std::sync::OnceLock::new();

    static SLA: SlaPolicy = SlaPolicy {
        default_days: 30,
        by_severity: crate::settings::SlaBySeverity {
            critical: Some(7),
            important: None,
            security: None,
            moderate: None,
            recommended: None,
            low: None,
            optional: None,
        },
        exempt: crate::settings::SlaExempt::NONE,
    };

    static NO_DEVICES: DeviceBacklogList = DeviceBacklogList {
        devices: Vec::new(),
        devices_total: 0,
    };
    static NO_INSTALLS: TimeToInstall = TimeToInstall {
        installs_queried: false,
        overall: None,
        by_organization: Vec::new(),
        by_severity: Vec::new(),
        installed_records: 0,
        excluded_records: 0,
    };

    fn no_backlogs() -> BacklogSheets<'static> {
        BacklogSheets {
            worst_devices: &NO_DEVICES,
            offline_backlog: &NO_DEVICES,
            time_to_install: &NO_INSTALLS,
        }
    }

    static CHANGES: std::sync::OnceLock<RunChanges> = std::sync::OnceLock::new();

    fn sample_row() -> PatchRow {
        PatchRow {
            device_id: 1,
            device_name: "srv01".into(),
            organization: "Contoso".into(),
            location: Some("HQ".into()),
            device_role: Some("DC".into()),
            os_name: Some("Windows Server 2022".into()),
            node_class: Some("WINDOWS_SERVER".into()),
            needs_reboot: true,
            reboot_expected: RebootExpected::None,
            offline: false,
            patch_type: "OS",
            kb: Some("KB5040434".into()),
            name: "Cumulative Update".into(),
            severity: "Critical",
            severity_rank: 5,
            status: "PENDING".into(),
            first_seen_ts: Some(1_777_000_000),
            installed_ts: None,
            product_identifier: None,
            cve_count: None,
            exploited_cves: None,
        }
    }

    fn device_summary(id: i64, name: &str, needs_reboot: bool) -> DeviceSummary {
        DeviceSummary {
            device_id: id,
            device_name: name.into(),
            organization: "Contoso".into(),
            location: Some("HQ".into()),
            device_role: None,
            os_name: Some("Windows Server 2022".into()),
            node_class: None,
            needs_reboot,
            reboot_reason: needs_reboot.then(|| "Windows Update".into()),
            pending_count: 4,
            offline: false,
            rollup_scope: crate::rows::RollupScope::Included,
            pending_by_severity: crate::rows::SeverityCounts {
                critical: 3,
                low: 1,
                ..Default::default()
            },
            past_sla: 2,
            urgent_past_sla: 2,
            failed_installs: None,
            last_contact: Some("2026-04-24 03:06 UTC".into()),
            last_contact_ts: Some(1_777_000_000),
            vulnerabilities: None,
        }
    }

    /// A cell as the reader sees it: a date-time as `YYYY-MM-DD HH:MM:SS` (what the
    /// cell *holds*, independent of its display format), anything else as its text.
    fn cell_text(c: &calamine::Data) -> String {
        match c {
            calamine::Data::DateTime(d) => {
                let (y, mo, day, h, mi, s, _) = d.to_ymd_hms_milli();
                format!("{y:04}-{mo:02}-{day:02} {h:02}:{mi:02}:{s:02}")
            }
            other => other.to_string(),
        }
    }

    fn column(columns: &[&str], title: &str) -> u32 {
        columns
            .iter()
            .position(|t| *t == title)
            .unwrap_or_else(|| panic!("no {title:?} column")) as u32
    }

    /// Dates are written as real Excel date-times, not as text: a text date sorts
    /// and filters as a string, so "first seen before May" was a string compare.
    /// Every date column — detail, failures, devices — goes through the same cell
    /// writer, and a missing date is an empty cell rather than a blank string.
    #[test]
    fn dates_are_real_excel_date_times_in_utc() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-dates.xlsx");
        let failures = vec![FailureGroup {
            patch_type: "OS",
            kb: Some("KB5040434".into()),
            name: "Cumulative Update".into(),
            severity: "Critical",
            severity_rank: 7,
            affected_devices: 1,
            device_names: vec!["srv01".into()],
            device_ids: vec![1],
            latest_failure: Some("2026-04-24 03:06 UTC".into()),
            latest_failure_ts: Some(1_777_000_000),
        }];
        write_workbook(
            create(&path),
            &[sample_row()],
            &[],
            &[],
            &[device_summary(1, "srv01", false)],
            &failures,
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let titles = |cols: &[TableColumn<PatchRow>]| cols.iter().map(|c| c.0).collect::<Vec<_>>();
        let detail = titles(&DETAIL_COLUMNS);
        let patches = wb.worksheet_range("Patches").unwrap();
        let seen = patches
            .get_value((1, column(&detail, "First Seen")))
            .unwrap();
        assert!(
            seen.is_datetime(),
            "First Seen is a date cell, got {seen:?}"
        );
        assert_eq!(cell_text(seen), "2026-04-24 03:06:40");
        assert!(
            patches
                .get_value((1, column(&detail, "Installed Date")))
                .is_none_or(|c| c.is_empty()),
            "an absent date is an empty cell"
        );

        let failures = wb.worksheet_range("Patch Failures").unwrap();
        let latest = failures.get_value((1, 5)).unwrap();
        assert_eq!(
            failures.get_value((0, 5)).unwrap().to_string(),
            "Latest Failure"
        );
        assert!(latest.is_datetime());
        assert_eq!(cell_text(latest), "2026-04-24 03:06:40");

        let devices = wb.worksheet_range("Devices").unwrap();
        let device_titles: Vec<&str> = DeviceSummary::DEVICE_COLUMNS.iter().map(|c| c.0).collect();
        let contact = devices
            .get_value((1, column(&device_titles, "Last Contact")))
            .unwrap();
        assert!(contact.is_datetime());
        assert_eq!(cell_text(contact), "2026-04-24 03:06:40");

        let _ = std::fs::remove_file(&path);
    }

    /// A timestamp Excel cannot hold (outside 1900–9999) degrades to text instead
    /// of failing the whole export on one corrupt record.
    #[test]
    fn an_unrepresentable_date_falls_back_to_text() {
        assert!(excel_date_time(1_777_000_000).is_some());
        assert!(excel_date_time(-3_000_000_000).is_none(), "before 1900");
        assert!(excel_date_time(300_000_000_000).is_none(), "after 9999");
        assert_eq!(
            clock_timestamp("2026-05-02 09:15:00 UTC"),
            Some(1_777_713_300)
        );
        assert_eq!(clock_timestamp("not a clock"), None);
    }

    /// The Devices sheet: one row per in-scope device, every severity band as its
    /// own column, and an excluded device labelled with its reason and left blank —
    /// not zero — in every rollup count, because an offline device's zero means
    /// "unknown", not "clean".
    #[test]
    fn the_devices_sheet_lists_every_device_and_blanks_the_excluded() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-devices.xlsx");
        let devices = vec![
            DeviceSummary {
                failed_installs: Some(2),
                ..device_summary(1, "srv01", false)
            },
            DeviceSummary {
                offline: true,
                rollup_scope: crate::rows::RollupScope::Offline,
                last_contact_ts: None,
                ..device_summary(2, "srv02", false)
            },
        ];
        write_workbook(
            create(&path),
            &[],
            &[],
            &[],
            &devices,
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let sheet = wb.worksheet_range("Devices").unwrap();
        let titles: Vec<&str> = DeviceSummary::DEVICE_COLUMNS.iter().map(|c| c.0).collect();
        let at = |row: u32, title: &str| {
            sheet
                .get_value((row, column(&titles, title)))
                .map(cell_text)
                .unwrap_or_default()
        };
        assert_eq!(at(0, "Pending Critical"), "Pending Critical");
        assert_eq!(at(1, "Device"), "srv01");
        assert_eq!(at(1, "Online"), "Yes");
        assert_eq!(at(1, "Compliance Scope"), "Included");
        assert_eq!(at(1, "Pending Critical"), "3");
        assert_eq!(at(1, "Pending Low"), "1");
        assert_eq!(at(1, "Pending Important"), "0");
        assert_eq!(at(1, "Urgent Past SLA"), "2");
        assert_eq!(at(1, "Failed Installs"), "2");

        assert_eq!(at(2, "Device"), "srv02");
        assert_eq!(at(2, "Online"), "No");
        assert_eq!(at(2, "Compliance Scope"), "Excluded (offline)");
        for title in ["Pending Critical", "Pending Low", "Urgent Past SLA"] {
            assert_eq!(at(2, title), "", "{title} is blank for an excluded device");
        }
        assert_eq!(
            at(2, "Failed Installs"),
            "",
            "unknown when Failed was not queried"
        );
        assert_eq!(at(2, "Last Contact"), "");

        // The scope note and the Failed Installs caveat sit under the data.
        assert_eq!(at(4, "Organization"), NOTE);
        assert_eq!(at(5, "Organization"), FAILED_INSTALLS_NOTE);

        let _ = std::fs::remove_file(&path);
    }

    /// With two organizations the Compliance sheet ends with the fleet total, then
    /// names the organizations it has no row for and points to the definitions.
    #[test]
    fn the_compliance_sheet_ends_with_the_total_and_names_missing_orgs() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-total.xlsx");
        let bucket = |org: &str| ComplianceBucket {
            organization: org.into(),
            devices_total: 4,
            ..meta().compliance_total.clone()
        };
        let missing = ["Fabrikam".to_string()];
        let with_missing = WorkbookMeta {
            uncounted_orgs: &missing,
            ..meta()
        };
        write_workbook(
            create(&path),
            &[sample_row()],
            &[bucket("Contoso"), bucket("Northwind")],
            &[],
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &with_missing,
        )
        .unwrap();
        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let sheet = wb.worksheet_range("Compliance").unwrap();
        let col0: Vec<String> = sheet
            .rows()
            .map(|r| r.first().map(cell_text).unwrap_or_default())
            .collect();
        assert_eq!(col0[1..4], ["Contoso", "Northwind", "All organizations"]);
        let notes = col0[4..].join("\n");
        assert!(
            notes.contains("Fabrikam has no online, patchable device"),
            "{notes}"
        );
        assert!(
            notes.contains("see the Definitions block on the About sheet"),
            "{notes}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn writes_readable_workbook_with_headers_and_rows() {
        let dir = std::env::temp_dir();
        let path = dir.join("npt-export-test.xlsx");
        let rows = vec![sample_row()];
        let compliance = vec![ComplianceBucket {
            organization: "Contoso".into(),
            devices_total: 2,
            devices_within_sla: 1,
            within_sla_pct: 50.0,
            devices_fully_patched: 1,
            fully_patched_pct: 50.0,
            urgent_pending: 3,
            urgent_past_sla: 1,
            awaiting_approval: 2,
            approved_not_installed: 1,
        }];
        let compliance_by_os = vec![OsCompliance {
            os: "Windows Server 2022".into(),
            devices_total: 2,
            devices_within_sla: 1,
            within_sla_pct: 50.0,
            devices_fully_patched: 1,
            fully_patched_pct: 50.0,
            urgent_pending: 3,
            urgent_past_sla: 1,
            awaiting_approval: 2,
            approved_not_installed: 1,
        }];
        write_workbook(
            create(&path),
            &rows,
            &compliance,
            &compliance_by_os,
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        // Read it back to prove it is a valid, populated workbook.
        use calamine::{Reader, Xlsx, open_workbook};
        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let range = wb.worksheet_range("Patches").unwrap();
        assert_eq!(range.get_value((0, 0)).unwrap().to_string(), "Organization");
        assert_eq!(range.get_value((1, 0)).unwrap().to_string(), "Contoso");
        assert_eq!(range.get_value((1, 7)).unwrap().to_string(), "KB5040434");
        let summary = wb.worksheet_range("Compliance").unwrap();
        assert_eq!(
            summary.get_value((0, 0)).unwrap().to_string(),
            "Organization"
        );
        assert_eq!(summary.get_value((1, 0)).unwrap().to_string(), "Contoso");
        let os = wb.worksheet_range("Compliance by OS").unwrap();
        assert_eq!(os.get_value((0, 0)).unwrap().to_string(), "OS");
        assert_eq!(
            os.get_value((1, 0)).unwrap().to_string(),
            "Windows Server 2022"
        );

        let _ = std::fs::remove_file(&path);
    }

    /// A workbook outlives the session that produced it, and until the About sheet
    /// existed it carried no timestamp at all — the only stamp was in the suggested
    /// file name, which survives exactly one rename. Both clocks must be on it: a
    /// re-filter recomputes over a warm cache, so `generated_at` alone would date a
    /// report to now over data fetched much earlier.
    #[test]
    fn the_about_sheet_records_both_clocks_the_filters_and_the_scope() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-about.xlsx");
        write_workbook(
            create(&path),
            &[sample_row()],
            &[],
            &[],
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let about = wb.worksheet_range("About").unwrap();
        let text: Vec<String> = about
            .rows()
            .map(|r| r.iter().map(cell_text).collect::<Vec<_>>().join("|"))
            .collect();
        let joined = text.join("\n");
        // The clocks are date cells like every other date in the workbook, and the
        // sheet says which zone they are in, since a date cell cannot.
        assert!(about.get_value((1, 1)).unwrap().is_datetime());
        assert!(about.get_value((2, 1)).unwrap().is_datetime());
        for expected in [
            "Generated|2026-05-02 09:15:00",
            "Patch data fetched|2026-05-02 08:40:00",
            "Time zone|UTC — every date and time in this workbook",
            "Devices in scope|2",
            "Offline devices|1",
            "Non-patchable devices|1",
            "Detail rows|1",
            "NinjaOne instance|https://eu.ninjarmm.com",
            "SLA policy|30 days (default); Critical 7 days",
            // No Installed status in the query: the About sheet says why the
            // Time to Install sheet is absent.
            "Select the Installed status",
            // The headline figures, then what every figure means.
            "Headline|Value",
            "Within SLA|87.5% (7 of 8 devices)",
            "Fully patched|62.5% (5 of 8 devices)",
            "Urgent pending|3 (1 past SLA)",
            "Excluded devices|2 (1 offline, 1 non-patchable)",
            "Definitions|Meaning",
            "Within SLA|A counted device with no pending patch past its severity's SLA window.",
            "First seen|The earlier of NinjaOne's record time",
            "2 of 9 pending records are dated by this app's record",
        ] {
            assert!(
                joined.contains(expected),
                "About sheet is missing {expected:?}:\n{joined}"
            );
        }
        assert!(joined.contains(NOTE), "the scope sentence rides along too");
        assert!(
            joined.contains(&format!("App version|{APP_VERSION}")),
            "the version that wrote the file:\n{joined}"
        );

        // And the facets, without which two workbooks off the same fleet under
        // different filters are indistinguishable once saved.
        for expected in [
            "Organizations|Contoso",
            "Patch type|OS and third-party patches",
            "Status|Pending, Failed",
            "Severity|CRITICAL",
        ] {
            assert!(
                joined.contains(expected),
                "About sheet is missing the {expected:?} facet:\n{joined}"
            );
        }
        // And under headings that say which sheets each tier narrows — the row-only
        // facets listed beside the Compliance sheet with no such note read as a
        // critical-only backlog.
        let every = joined.find("Filters (every sheet)").expect("fleet heading");
        let patch = joined
            .find("Patch filters (Patches, Patch Failures and Time to Install sheets only)")
            .expect("patch heading");
        let status = joined.find("Status|Pending, Failed").unwrap();
        let orgs = joined.find("Organizations|Contoso").unwrap();
        assert!(every < orgs && orgs < patch && patch < status);

        let _ = std::fs::remove_file(&path);
    }

    /// No one string can fail the workbook. An exploit-data sentence quoting a
    /// feed's oversized catalog version, and a scope note naming more organizations
    /// than a cell holds, used to make `write_string` refuse and the export fail
    /// whole; now each is cut to Excel's limit on the About sheet and under the data.
    #[test]
    fn an_oversized_sentence_or_note_still_exports() {
        use crate::rows::CELL_MAX_CHARS;
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-oversized.xlsx");
        let sentence = format!(
            "CVEs and exploited marks come from CISA's catalog {}.",
            "9".repeat(40_000)
        );
        let note = format!("Excluded: {}", "Contoso, ".repeat(5_000));
        let meta = WorkbookMeta {
            exploit_data: &sentence,
            scope_note: &note,
            ..meta()
        };
        write_workbook(
            create(&path),
            &[sample_row()],
            &[],
            &[],
            &[device_summary(1, "srv01", false)],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta,
        )
        .expect("an oversized sentence is cut, not fatal");

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let about = wb.worksheet_range("About").unwrap();
        let exploit = about
            .rows()
            .find(|r| r.first().map(cell_text).as_deref() == Some("Exploit data"))
            .map(|r| cell_text(&r[1]))
            .expect("the exploit-data row");
        assert_eq!(exploit.chars().count(), CELL_MAX_CHARS);
        assert!(exploit.ends_with('…'));
        let devices = wb.worksheet_range("Devices").unwrap();
        let under = devices.get_value((3, 0)).map(cell_text).unwrap_or_default();
        assert_eq!(under.chars().count(), CELL_MAX_CHARS, "the scope note");

        let _ = std::fs::remove_file(&path);
    }

    /// The compliance sheets assert "N offline devices excluded"; the detail sheet
    /// has to let a reader act on that. `PatchRow` carried the flag all along and
    /// the in-app table draws an "offline" chip from it — only the workbook dropped
    /// it, leaving the compliance denominator impossible to reproduce by hand.
    #[test]
    fn the_detail_sheet_reports_whether_a_device_was_offline() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-offline.xlsx");
        let rows = vec![
            sample_row(),
            PatchRow {
                offline: true,
                device_id: 2,
                device_name: "srv02".into(),
                ..sample_row()
            },
        ];
        write_workbook(
            create(&path),
            &rows,
            &[],
            &[],
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let range = wb.worksheet_range("Patches").unwrap();
        let col = DETAIL_COLUMNS
            .iter()
            .position(|(title, _)| *title == "Offline")
            .expect("the detail sheet declares an Offline column") as u32;
        assert_eq!(range.get_value((0, col)).unwrap().to_string(), "Offline");
        assert_eq!(range.get_value((1, col)).unwrap().to_string(), "No");
        assert_eq!(range.get_value((2, col)).unwrap().to_string(), "Yes");

        let _ = std::fs::remove_file(&path);
    }

    /// The reboot columns say whose flag each is: the device's pending reboot as
    /// Yes/No, and the patch's own: NinjaOne's Yes / Maybe / No when the record carries
    /// one, else "Likely" from the name estimate, else blank. "No" only ever comes from
    /// NinjaOne, never from the estimate (a pending kernel update used to read "No").
    #[test]
    fn the_detail_sheet_separates_the_device_reboot_flag_from_the_patch_estimate() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-reboot.xlsx");
        let rows = vec![
            PatchRow {
                needs_reboot: false,
                reboot_expected: RebootExpected::Likely,
                ..sample_row()
            },
            PatchRow {
                needs_reboot: true,
                reboot_expected: RebootExpected::None,
                ..sample_row()
            },
            PatchRow {
                reboot_expected: RebootExpected::Yes,
                ..sample_row()
            },
            PatchRow {
                reboot_expected: RebootExpected::Maybe,
                ..sample_row()
            },
            PatchRow {
                reboot_expected: RebootExpected::No,
                ..sample_row()
            },
        ];
        write_workbook(
            create(&path),
            &rows,
            &[],
            &[],
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let range = wb.worksheet_range("Patches").unwrap();
        let col = |title: &str| {
            DETAIL_COLUMNS
                .iter()
                .position(|(t, _)| *t == title)
                .unwrap_or_else(|| panic!("no {title:?} column")) as u32
        };
        let cell = |row: u32, title: &str| range.get_value((row, col(title))).unwrap().to_string();
        assert!(DETAIL_COLUMNS.iter().all(|(t, _)| *t != "Needs Reboot"));
        assert_eq!(cell(1, "Device Reboot Pending"), "No");
        assert_eq!(cell(1, "Reboot Expected"), "Likely");
        assert_eq!(cell(2, "Device Reboot Pending"), "Yes");
        assert_eq!(cell(2, "Reboot Expected"), "");
        assert_eq!(cell(3, "Reboot Expected"), "Yes");
        assert_eq!(cell(4, "Reboot Expected"), "Maybe");
        assert_eq!(cell(5, "Reboot Expected"), "No");

        // Both are defined on the About sheet, since the streamed Patches sheet
        // carries no notes of its own.
        let about = wb.worksheet_range("About").unwrap();
        for &(term, _) in REBOOT_COLUMN_NOTES.iter().chain(&CVE_COLUMN_NOTES) {
            assert!(
                about.rows().any(|r| r.first().is_some_and(|c| *c == term)),
                "About defines {term:?}"
            );
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn omits_empty_sheets_and_writes_the_reboot_sheet() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-conditional.xlsx");

        // Reboot devices present but no compliance rows: the Compliance sheet is
        // omitted while Needs Reboot is written.
        let reboot = vec![device_summary(7, "srv07", true)];
        write_workbook(
            create(&path),
            &[],
            &[],
            &[],
            &reboot,
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let sheets = wb.sheet_names().to_owned();
        assert!(sheets.contains(&"Patches".to_string()));
        assert!(sheets.contains(&"Needs Reboot".to_string()));
        assert!(
            !sheets.contains(&"Compliance".to_string()),
            "an empty compliance set omits the Compliance sheet"
        );
        assert!(
            !sheets.contains(&"Compliance by OS".to_string()),
            "an empty OS-compliance set omits the Compliance by OS sheet"
        );
        assert!(
            !sheets.contains(&"Patch Failures".to_string()),
            "an empty failure set omits the Patch Failures sheet"
        );
        assert!(
            sheets.contains(&"About".to_string()),
            "the provenance sheet is written whatever the data sheets contain"
        );
        assert_eq!(
            sheets.first().map(String::as_str),
            Some("Patches"),
            "About goes last so the workbook still opens on the detail table"
        );
        let reboot_range = wb.worksheet_range("Needs Reboot").unwrap();
        assert_eq!(
            reboot_range.get_value((0, 0)).unwrap().to_string(),
            "Organization"
        );
        assert_eq!(reboot_range.get_value((1, 3)).unwrap().to_string(), "srv07");
        assert_eq!(
            reboot_range.get_value((1, 6)).unwrap().to_string(),
            "Windows Update",
            "the reboot list carries NinjaOne's reason"
        );

        let _ = std::fs::remove_file(&path);
    }

    /// The approval split rides the shared compliance columns onto both compliance
    /// sheets, and the stuck devices get a sheet of their own with the threshold
    /// stated beneath — "stuck" means nothing without it.
    #[test]
    fn writes_the_approval_columns_and_the_stuck_approvals_sheet() {
        use crate::rows::StuckDevice;
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-approvals.xlsx");
        let compliance = vec![ComplianceBucket {
            organization: "Contoso".into(),
            devices_total: 2,
            devices_within_sla: 1,
            within_sla_pct: 50.0,
            devices_fully_patched: 1,
            fully_patched_pct: 50.0,
            urgent_pending: 3,
            urgent_past_sla: 1,
            awaiting_approval: 4,
            approved_not_installed: 2,
        }];
        let approvals = ApprovalBacklog {
            awaiting_approval: 4,
            approved_not_installed: 2,
            stuck_after_days: 30,
            stuck_patches: 2,
            stuck_devices_total: 1,
            stuck_devices: vec![StuckDevice {
                device_id: 7,
                device_name: "srv07".into(),
                organization: "Contoso".into(),
                patches: 2,
                oldest_first_seen: Some("2026-01-02 00:00 UTC".into()),
                oldest_first_seen_ts: Some(1_767_312_000),
            }],
        };
        write_workbook(
            create(&path),
            &[],
            &compliance,
            &[],
            &[],
            &[],
            &no_backlogs(),
            &approvals,
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let summary = wb.worksheet_range("Compliance").unwrap();
        assert_eq!(
            summary.get_value((0, 8)).unwrap().to_string(),
            "Awaiting Approval"
        );
        assert_eq!(summary.get_value((1, 8)).unwrap().to_string(), "4");
        assert_eq!(
            summary.get_value((0, 9)).unwrap().to_string(),
            "Approved, Not Installed"
        );
        assert_eq!(summary.get_value((1, 9)).unwrap().to_string(), "2");

        let stuck = wb.worksheet_range("Stuck Approvals").unwrap();
        assert_eq!(stuck.get_value((0, 0)).unwrap().to_string(), "Device");
        assert_eq!(stuck.get_value((1, 0)).unwrap().to_string(), "srv07");
        assert_eq!(stuck.get_value((1, 2)).unwrap().to_string(), "2");
        assert_eq!(
            stuck.get_value((1, 3)).unwrap().to_string(),
            "2026-01-02 00:00 UTC"
        );
        let note = stuck.get_value((3, 0)).unwrap().to_string();
        assert!(note.contains("more than 30 days"), "{note}");
        let _ = std::fs::remove_file(&path);

        // No stuck device, no sheet.
        let path = std::env::temp_dir().join("npt-export-no-stuck.xlsx");
        write_workbook(
            create(&path),
            &[],
            &compliance,
            &[],
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();
        let wb: Xlsx<_> = open_workbook(&path).unwrap();
        assert!(!wb.sheet_names().contains(&"Stuck Approvals".to_string()));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_changes_sheet_lists_each_change_and_states_its_baseline() {
        use crate::changes::ChangeItem;
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-changes.xlsx");
        let item = |device: &str| ChangeItem {
            device_id: 1,
            device_name: device.into(),
            patch_type: "OS".into(),
            kb: Some("KB5040434".into()),
            name: "Cumulative Update".into(),
            severity: "Critical".into(),
            severity_rank: 5,
        };
        let changes = RunChanges {
            previous_at: Some("2026-05-01 09:00:00 UTC".into()),
            tracks_pending: true,
            tracks_failed: false,
            new_pending: 1,
            resolved: 1,
            new_pending_items: vec![item("srv01")],
            resolved_items: vec![item("srv02")],
            ..Default::default()
        };
        let with_changes = WorkbookMeta {
            changes: &changes,
            ..meta()
        };
        write_workbook(
            create(&path),
            &[],
            &[],
            &[],
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &with_changes,
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let range = wb.worksheet_range("Changes").unwrap();
        assert_eq!(range.get_value((0, 0)).unwrap().to_string(), "Change");
        assert_eq!(
            range.get_value((1, 0)).unwrap().to_string(),
            "Newly pending"
        );
        assert_eq!(range.get_value((2, 0)).unwrap().to_string(), "Resolved");
        assert_eq!(range.get_value((2, 1)).unwrap().to_string(), "srv02");
        assert_eq!(
            range.get_value((4, 0)).unwrap().to_string(),
            "Since 2026-05-01 09:00:00 UTC: 1 newly pending, 1 resolved, 0 newly failed."
        );
        let notes: Vec<String> = (5..8)
            .filter_map(|r| range.get_value((r, 0)).map(|v| v.to_string()))
            .collect();
        assert!(
            notes.iter().any(|n| n.contains("Failed is not selected")),
            "the caveat that resolved includes failed installs travels with the sheet: {notes:?}"
        );
        let _ = std::fs::remove_file(&path);

        // No baseline: no sheet, rather than an empty table reading "nothing changed".
        write_workbook(
            create(&path),
            &[],
            &[],
            &[],
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();
        let wb: Xlsx<_> = open_workbook(&path).unwrap();
        assert!(!wb.sheet_names().contains(&"Changes".to_string()));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn writes_the_patch_failures_sheet_when_present() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-failures.xlsx");

        let failures = vec![FailureGroup {
            patch_type: "OS",
            kb: Some("KB5040434".into()),
            name: "Cumulative Update".into(),
            severity: "Critical",
            severity_rank: 5,
            affected_devices: 3,
            device_names: vec!["srv01".into(), "srv02".into(), "srv03".into()],
            device_ids: vec![1, 2, 3],
            latest_failure: Some("2026-05-01 00:00 UTC".into()),
            latest_failure_ts: Some(1_777_000_000),
        }];
        write_workbook(
            create(&path),
            &[],
            &[],
            &[],
            &[],
            &failures,
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let range = wb.worksheet_range("Patch Failures").unwrap();
        assert_eq!(range.get_value((0, 0)).unwrap().to_string(), "Severity");
        assert_eq!(range.get_value((1, 2)).unwrap().to_string(), "KB5040434");
        assert_eq!(range.get_value((1, 4)).unwrap().to_string(), "3");
        assert_eq!(
            range.get_value((0, 6)).unwrap().to_string(),
            "Devices",
            "the device list is the last column"
        );
        assert_eq!(
            range.get_value((1, 6)).unwrap().to_string(),
            "srv01, srv02, srv03",
            "every affected device name is comma-joined"
        );

        let _ = std::fs::remove_file(&path);
    }

    /// A patch failing on a few thousand devices joined its names past Excel's
    /// 32,767-character cell limit, and the one rejected cell failed the whole
    /// export. The list now ends in "… and N more" inside the limit.
    #[test]
    fn a_fleet_wide_failure_list_fits_in_one_cell() {
        use crate::rows::CELL_MAX_CHARS;
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-huge-failure.xlsx");

        let names: Vec<std::sync::Arc<str>> = (0..5_000)
            .map(|i| format!("workstation-{i:05}.corp.example").into())
            .collect();
        let failures = vec![FailureGroup {
            patch_type: "OS",
            kb: Some("KB5040434".into()),
            name: "Cumulative Update".into(),
            severity: "Critical",
            severity_rank: 7,
            affected_devices: names.len(),
            device_ids: (0..).take(names.len()).collect(),
            device_names: names,
            latest_failure: None,
            latest_failure_ts: None,
        }];
        // A free-text facet past the cap is clamped rather than failing too.
        let scope = QueryScope {
            facets: vec![("Organizations", "x".repeat(CELL_MAX_CHARS + 10))],
            ..Default::default()
        };
        let meta = WorkbookMeta {
            scope: &scope,
            ..meta()
        };
        write_workbook(
            create(&path),
            &[],
            &[],
            &[],
            &[],
            &failures,
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta,
        )
        .expect("the export no longer fails on a long cell");

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let range = wb.worksheet_range("Patch Failures").unwrap();
        let cell = range.get_value((1, 6)).unwrap().to_string();
        assert!(cell.chars().count() <= CELL_MAX_CHARS);
        assert!(cell.starts_with("workstation-00000.corp.example, "));
        let more = cell.rsplit("… and ").next().unwrap();
        let dropped: usize = more.trim_end_matches(" more").parse().unwrap();
        let shown = cell.matches("workstation-").count();
        assert_eq!(
            shown + dropped,
            5_000,
            "the count accounts for every device"
        );

        let _ = std::fs::remove_file(&path);
    }

    /// Past Excel's row limit the detail rows continue on numbered sheets instead
    /// of failing the export; nothing is dropped and About still goes last. The
    /// detail sheets are low-memory (streamed) sheets, so this also pins that every
    /// cell of every row survives that mode exactly as the column accessors produce
    /// it: text through the shared string table (organizations repeat across rows
    /// and sheets), counts, and dates, blank ones included.
    #[test]
    fn detail_rows_past_one_sheet_continue_on_numbered_sheets() {
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-split.xlsx");
        let rows: Vec<PatchRow> = (0..5)
            .map(|i| PatchRow {
                device_id: i + 1,
                device_name: format!("srv{i}").into(),
                organization: if i % 2 == 0 { "Contoso" } else { "Fabrikam" }.into(),
                installed_ts: (i == 3).then_some(1_777_100_000),
                ..sample_row()
            })
            .collect();
        write_workbook_split(
            create(&path),
            &rows,
            &[],
            &[],
            &[],
            &[],
            &no_backlogs(),
            &ApprovalBacklog::default(),
            &meta(),
            2,
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        assert_eq!(
            wb.sheet_names(),
            ["Patches", "Patches (2)", "Patches (3)", "About"]
        );
        let mut seen = Vec::new();
        for sheet in ["Patches", "Patches (2)", "Patches (3)"] {
            let range = wb.worksheet_range(sheet).unwrap();
            assert_eq!(
                range.get_value((0, 0)).unwrap().to_string(),
                "Organization",
                "{sheet} repeats the header"
            );
            for r in 1..range.height() as u32 {
                seen.push(range.get_value((r, 3)).unwrap().to_string());
                let row = &rows[seen.len() - 1];
                for (c, (title, value)) in DETAIL_COLUMNS.iter().enumerate() {
                    let got = range.get_value((r, c as u32));
                    let expected = match value(row) {
                        TableCell::Text(t) => Some(t),
                        TableCell::Count(n) => Some(n.to_string()),
                        TableCell::Number(n) => Some(n.to_string()),
                        TableCell::DateTime(ts) => ts.map(|ts| {
                            jiff::Timestamp::from_second(ts)
                                .unwrap()
                                .strftime("%Y-%m-%d %H:%M:%S")
                                .to_string()
                        }),
                    };
                    match expected {
                        Some(want) => assert_eq!(
                            got.map(cell_text).as_deref(),
                            Some(want.as_str()),
                            "{sheet} row {r} {title}"
                        ),
                        None => assert!(
                            got.is_none_or(|c| c.is_empty()),
                            "{sheet} row {r} {title} is blank"
                        ),
                    }
                }
            }
        }
        assert_eq!(seen, ["srv0", "srv1", "srv2", "srv3", "srv4"]);

        let _ = std::fs::remove_file(&path);
    }

    /// The worst-devices, offline-backlog and time-to-install sheets: written
    /// through the shared columns, each with the notes that say what it covers.
    #[test]
    fn writes_the_backlog_and_install_time_sheets() {
        use crate::rows::{DeviceBacklog, InstallLatency, SeverityCounts};
        use calamine::{Reader, Xlsx, open_workbook};
        let path = std::env::temp_dir().join("npt-export-backlogs.xlsx");
        let device = DeviceBacklog {
            device_id: 7,
            device_name: "srv07".into(),
            organization: "Contoso".into(),
            os_name: Some("Windows Server 2022".into()),
            pending: SeverityCounts {
                critical: 2,
                low: 1,
                ..Default::default()
            },
            pending_total: 3,
            past_sla: 2,
            oldest_first_seen: Some("2026-03-01 00:00 UTC".into()),
            oldest_first_seen_ts: Some(1_772_323_200),
            latest_collected: Some("2026-04-01 00:00 UTC".into()),
            latest_collected_ts: Some(1_775_001_600),
            last_contact: None,
            last_contact_ts: None,
        };
        let worst = DeviceBacklogList {
            devices: vec![device.clone()],
            devices_total: 40,
        };
        let offline = DeviceBacklogList {
            devices: vec![device],
            devices_total: 1,
        };
        let latency = |group, label: &str| InstallLatency {
            group,
            label: label.into(),
            samples: 4,
            median_days: 2.25,
            p90_days: 9.0,
        };
        let installs = TimeToInstall {
            installs_queried: true,
            overall: Some(latency("Overall", "All installs")),
            by_organization: vec![latency("Organization", "Contoso")],
            by_severity: vec![latency("Severity", "Critical")],
            installed_records: 5,
            excluded_records: 1,
        };
        let backlogs = BacklogSheets {
            worst_devices: &worst,
            offline_backlog: &offline,
            time_to_install: &installs,
        };
        write_workbook(
            create(&path),
            &[],
            &[],
            &[],
            &[],
            &[],
            &backlogs,
            &ApprovalBacklog::default(),
            &meta(),
        )
        .unwrap();

        let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
        let sheets = wb.sheet_names().to_owned();
        assert_eq!(sheets.last().map(String::as_str), Some("About"));
        let dump = |wb: &mut Xlsx<_>, name: &str| -> String {
            wb.worksheet_range(name)
                .unwrap()
                .rows()
                .map(|r| {
                    r.iter()
                        .map(|c| c.to_string())
                        .collect::<Vec<_>>()
                        .join("|")
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let w = dump(&mut wb, "Worst Devices");
        assert!(w.starts_with(
            "Organization|Device|OS|Past SLA|Pending Patches|Oldest First Seen|Pending by Severity"
        ));
        assert!(
            w.contains(
                "Contoso|srv07|Windows Server 2022|2|3|2026-03-01 00:00 UTC|Critical 2 · Low 1"
            ),
            "{w}"
        );
        assert!(
            w.contains("Top 1 of 40 devices."),
            "a capped list says so:\n{w}"
        );
        assert!(w.contains(WORST_DEVICES_NOTE));
        assert!(w.contains("SLA policy: 30 days (default); Critical 7 days."));

        let o = dump(&mut wb, "Offline Backlog");
        assert!(o.contains("Latest Patch Data Collected"));
        assert!(o.contains("2026-04-01 00:00 UTC"));
        assert!(o.contains("1 device."));
        assert!(o.contains(OFFLINE_BACKLOG_NOTE));

        let t = dump(&mut wb, "Time to Install");
        assert!(t.contains("Overall|All installs|4|2.3|9"), "{t}");
        assert!(t.contains("Organization|Contoso"));
        assert!(t.contains("Severity|Critical"));
        assert!(t.contains(TIME_TO_INSTALL_NOTE));

        let about = dump(&mut wb, "About");
        assert!(about.contains("See the Time to Install sheet."));

        let _ = std::fs::remove_file(&path);
    }

    /// The README's Excel export bullet names every sheet in bold. The names come
    /// from a workbook built here with every sheet's gate filled, and that workbook
    /// is held to the sheet names written out in this file's non-test source, so a
    /// new sheet the input does not fill is caught too, provided its name is written
    /// inline in the `write_sheet`/`fill_sheet` call.
    #[test]
    fn the_readme_names_every_sheet_of_the_workbook() {
        use crate::changes::ChangeItem;
        use crate::rows::{DeviceBacklog, InstallLatency, SeverityCounts, StuckDevice};
        use calamine::{Reader, Xlsx, open_workbook};
        use std::collections::BTreeSet;

        let compliance = vec![meta().compliance_total.clone()];
        let by_os = vec![OsCompliance {
            os: "Windows Server 2022".into(),
            devices_total: 1,
            devices_within_sla: 1,
            within_sla_pct: 100.0,
            devices_fully_patched: 1,
            fully_patched_pct: 100.0,
            urgent_pending: 0,
            urgent_past_sla: 0,
            awaiting_approval: 0,
            approved_not_installed: 0,
        }];
        let failures = vec![FailureGroup {
            patch_type: "OS",
            kb: None,
            name: "Cumulative Update".into(),
            severity: "Critical",
            severity_rank: 5,
            affected_devices: 1,
            device_names: vec!["srv01".into()],
            device_ids: vec![1],
            latest_failure: None,
            latest_failure_ts: None,
        }];
        let approvals = ApprovalBacklog {
            stuck_devices: vec![StuckDevice {
                device_id: 1,
                device_name: "srv01".into(),
                organization: "Contoso".into(),
                patches: 1,
                oldest_first_seen: None,
                oldest_first_seen_ts: None,
            }],
            ..Default::default()
        };
        let backlog = DeviceBacklogList {
            devices: vec![DeviceBacklog {
                device_id: 1,
                device_name: "srv01".into(),
                organization: "Contoso".into(),
                os_name: None,
                pending: SeverityCounts::default(),
                pending_total: 1,
                past_sla: 1,
                oldest_first_seen: None,
                oldest_first_seen_ts: None,
                latest_collected: None,
                latest_collected_ts: None,
                last_contact: None,
                last_contact_ts: None,
            }],
            devices_total: 1,
        };
        let installs = TimeToInstall {
            installs_queried: true,
            overall: Some(InstallLatency {
                group: "Overall",
                label: "All installs".into(),
                samples: 1,
                median_days: 1.0,
                p90_days: 1.0,
            }),
            ..Default::default()
        };
        let changes = RunChanges {
            previous_at: Some("2026-05-01 09:00:00 UTC".into()),
            resolved: 1,
            resolved_items: vec![ChangeItem {
                device_id: 1,
                device_name: "srv01".into(),
                patch_type: "OS".into(),
                kb: None,
                name: "Cumulative Update".into(),
                severity: "Critical".into(),
                severity_rank: 5,
            }],
            ..Default::default()
        };
        let path = std::env::temp_dir().join("npt-export-readme.xlsx");
        write_workbook(
            create(&path),
            &[sample_row()],
            &compliance,
            &by_os,
            &[device_summary(1, "srv01", true)],
            &failures,
            &BacklogSheets {
                worst_devices: &backlog,
                offline_backlog: &backlog,
                time_to_install: &installs,
            },
            &approvals,
            &WorkbookMeta {
                changes: &changes,
                ..meta()
            },
        )
        .unwrap();
        let wb: Xlsx<_> = open_workbook(&path).unwrap();
        let sheets: BTreeSet<String> = wb.sheet_names().into_iter().collect();
        let _ = std::fs::remove_file(&path);

        // rustfmt puts each sheet name handed to `write_sheet`/`fill_sheet` on a
        // line of its own, directly above the column table; other string literals
        // on their own lines are not sheets. The About sheet is named through
        // `set_name`.
        let source = include_str!("export.rs");
        let source = source.split("#[cfg(test)]").next().unwrap_or_default();
        let lines = source.lines().map(str::trim);
        let literals: BTreeSet<String> = lines
            .clone()
            .zip(lines.skip(1))
            .filter_map(|(line, next)| {
                line.strip_prefix('"')
                    .and_then(|l| l.strip_suffix("\","))
                    .filter(|_| next.contains("COLUMNS"))
                    .or_else(|| {
                        line.split_once("set_name(\"")
                            .and_then(|(_, l)| l.split_once('"'))
                            .map(|(name, _)| name)
                    })
            })
            .map(str::to_string)
            .collect();
        assert_eq!(
            sheets, literals,
            "every sheet export.rs names must be written by this test's input"
        );

        // The bullet is its first line plus the indented lines under it, joined so
        // that a bold name wrapped across two lines still reads as one.
        let mut lines = include_str!("../../README.md")
            .lines()
            .skip_while(|l| !l.starts_with("- **Excel export**"));
        let first = lines.next().expect("the README's Excel export bullet");
        let bullet = std::iter::once(first)
            .chain(lines.take_while(|l| l.starts_with("  ")))
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(" ");
        let bold: BTreeSet<&str> = bullet.split("**").skip(1).step_by(2).collect();
        let missing: Vec<&String> = sheets
            .iter()
            .filter(|name| !bold.contains(name.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "the README's Excel export bullet does not name in bold: {missing:?}"
        );
    }
}
