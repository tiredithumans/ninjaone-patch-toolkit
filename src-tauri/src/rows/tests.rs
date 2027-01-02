use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};

use crate::model::{Device, Patch, PatchRow, PatchStatus};

use super::shared::{group_thousands, strip_version_token};
use super::*;
use crate::filter::FilterParams;
use crate::settings::{SlaBySeverity, SlaExempt, SlaPolicy};

/// Composes the two halves of paging the way `AppState::with_sorted_result`
/// does — build the order once, then slice it — so these assertions still
/// describe what a real page request produces. Keeping the composition in one
/// helper is also what makes a divergence between `sort_order` and `page_rows`
/// visible here rather than only in the app.
fn sorted_page(
    rows: &[PatchRow],
    offset: usize,
    limit: usize,
    sort: Option<RowSort>,
) -> Vec<PatchRow> {
    let order = sort.map(|s| sort_order(rows, s));
    page_rows(rows, order.as_deref(), offset, limit)
}

/// Borrows an owned patch fixture into the `PatchRecord` views the rollups take,
/// dated by NinjaOne's own time. Production builds these by filtering the `Arc`
/// cache; the tests own theirs.
fn refs(patches: &[Patch]) -> Vec<PatchRecord<'_>> {
    patches.iter().map(PatchRecord::vendor).collect()
}

/// The device summaries a rollup test needs, built with no failed-install data.
fn summaries_for(
    devices: &[&Device],
    current: &[PatchRecord<'_>],
    sla: &SlaCutoffs,
    maps: &LookupMaps,
) -> Vec<DeviceSummary> {
    build_device_summaries(devices, current, None, sla, maps)
}

/// Guards the one hand-maintained pairing left in the severity vocabulary: a
/// field added to `SeverityCounts` but not to `BANDS` makes `total()` disagree
/// with the fields, and everything derived from `BANDS` (the report's chart, its
/// legend, its denominator) would silently drop that band.
///
/// The Devices sheet's band columns are declared by hand (a `const` cannot build
/// "Pending {label}"), so this pins them to `SeverityCounts::BANDS`: one column per
/// band, in its order, each reading its own band.
#[test]
fn device_band_headers_follow_the_bands() {
    assert_eq!(DEVICE_BAND_HEADERS.len(), SeverityCounts::BANDS.len());
    for (header, (label, _)) in DEVICE_BAND_HEADERS.iter().zip(SeverityCounts::BANDS) {
        assert_eq!(*header, format!("Pending {label}"));
    }

    let d = DeviceSummary {
        device_id: 1,
        device_name: "srv1".into(),
        organization: "Org".into(),
        location: None,
        device_role: None,
        os_name: None,
        node_class: None,
        needs_reboot: false,
        reboot_reason: None,
        pending_count: 0,
        offline: false,
        rollup_scope: RollupScope::Included,
        pending_by_severity: SeverityCounts {
            critical: 2,
            important: 3,
            security: 5,
            moderate: 7,
            recommended: 11,
            low: 13,
            optional: 17,
            unknown: 19,
        },
        past_sla: 0,
        urgent_past_sla: 0,
        failed_installs: None,
        last_contact: None,
        last_contact_ts: None,
        vulnerabilities: None,
    };
    let read: Vec<usize> = DeviceSummary::DEVICE_COLUMNS
        .iter()
        .filter(|(title, _)| DEVICE_BAND_HEADERS.contains(title))
        .map(|(_, get)| match get(&d) {
            TableCell::Count(n) => n,
            _ => panic!("a band cell of an included device is a count"),
        })
        .collect();
    assert_eq!(read, vec![2, 3, 5, 7, 11, 13, 17, 19]);
}

/// Distinct prime-ish values so a duplicated or transposed accessor is caught
/// too, not just a missing one.
#[test]
fn total_severity_is_the_sum_of_its_bands() {
    let c = SeverityCounts {
        critical: 2,
        important: 3,
        security: 5,
        moderate: 7,
        recommended: 11,
        low: 13,
        optional: 17,
        unknown: 19,
    };
    assert_eq!(
        c.total(),
        2 + 3 + 5 + 7 + 11 + 13 + 17 + 19,
        "SeverityCounts::BANDS must cover every field exactly once"
    );

    // Each accessor must read a distinct field, in the declared order.
    let read: Vec<usize> = SeverityCounts::BANDS
        .iter()
        .map(|(_, get)| get(&c))
        .collect();
    assert_eq!(read, vec![2, 3, 5, 7, 11, 13, 17, 19]);

    let labels: Vec<&str> = SeverityCounts::BANDS.iter().map(|(l, _)| *l).collect();
    assert_eq!(
        labels,
        vec![
            "Critical",
            "Important",
            "Security",
            "Moderate",
            "Recommended",
            "Low",
            "Optional",
            "Unknown"
        ],
        "band order mirrors Severity::rank(), most urgent first"
    );

    // Each band is labelled by the variant it counts, and the variants run strictly
    // most-to-least urgent — so a band cannot be relabelled, or reordered away from
    // the severity sort, without this failing.
    use crate::model::Severity;
    let variants = [
        Severity::Critical,
        Severity::Important,
        Severity::Security,
        Severity::Moderate,
        Severity::Recommended,
        Severity::Low,
        Severity::Optional,
        Severity::Unknown,
    ];
    assert_eq!(labels, variants.map(Severity::label));
    assert!(variants.windows(2).all(|w| w[0].rank() > w[1].rank()));
}

/// `AddAssign` is the other field-wise site; it must agree with `BANDS` too.
#[test]
fn severity_counts_add_assign_sums_every_band() {
    let a = SeverityCounts {
        critical: 1,
        important: 2,
        security: 3,
        moderate: 4,
        recommended: 5,
        low: 6,
        optional: 7,
        unknown: 8,
    };
    let mut sum = SeverityCounts::default();
    sum += &a;
    sum += &a;
    assert_eq!(sum.total(), a.total() * 2);
    for ((_, get), expected) in SeverityCounts::BANDS
        .iter()
        .zip([2, 4, 6, 8, 10, 12, 14, 16])
    {
        assert_eq!(get(&sum), expected);
    }
}
use crate::model::OsInfo;

fn device(id: i64, org: i64, os: &str) -> Device {
    Device {
        id,
        system_name: Some(format!("srv{id}")),
        display_name: Some(format!("srv{id}")),
        organization_id: Some(org),
        location_id: Some(100),
        node_role_id: Some(2),
        node_class: Some("WINDOWS_SERVER".into()),
        offline: Some(false),
        os: Some(OsInfo {
            name: Some(os.into()),
            needs_reboot: Some(id % 2 == 0),
        }),
        last_contact: None,
        pending_reboot_reason: None,
        vulnerabilities: None,
    }
}

fn patch(device_id: i64, status: &str, sev: &str, first_seen_days_ago: Option<i64>) -> Patch {
    Patch {
        device_id: Some(device_id),
        kb_number: Some("KB5040434".into()),
        name: Some("Cumulative Update".into()),
        severity: Some(sev.into()),
        status: Some(status.into()),
        collected_timestamp: first_seen_days_ago
            .map(|d| (Timestamp::now() - crate::model::days(d)).as_second() as f64),
        release_timestamp: None,
        reboot_required: None,
        installed_timestamp: None,
        product_identifier: None,
    }
}

/// 30 days for every band, none held to No SLA, cut at the current clock. Not the
/// shipped default (which exempts Optional): these tests are about the window, and
/// several use Optional records as ordinary aged backlog.
fn sla30() -> SlaCutoffs {
    let policy = SlaPolicy {
        exempt: SlaExempt::NONE,
        ..SlaPolicy::default()
    };
    SlaCutoffs::new(&policy, Timestamp::now())
}

fn maps() -> LookupMaps {
    LookupMaps {
        orgs: HashMap::from([(10, "Contoso".to_string())]),
        locations: HashMap::from([(100, "HQ".to_string())]),
        roles: HashMap::from([(2, "Domain Controller".to_string())]),
        device_groups: HashMap::from([(7, "Patch ring 1".to_string())]),
    }
}

/// A row must not disagree with itself. Some NinjaOne endpoints return these
/// `*At` fields in **milliseconds**; the displayed date goes through
/// `unix_to_datetime` (which normalises), so writing the raw value into the sort
/// timestamp made a millisecond-valued record render as 2026 while sorting as a
/// year-58000 date — always winning "latest failure" and the First-seen sort.
#[test]
fn row_timestamps_are_normalised_like_the_dates_beside_them() {
    let seconds = 1_777_000_000_f64;
    let mut ms_patch = patch(1, "FAILED", "CRITICAL", None);
    ms_patch.collected_timestamp = Some(seconds * 1000.0);
    ms_patch.installed_timestamp = Some(seconds * 1000.0);

    let devices = [device(1, 10, "Windows Server 2022")];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let patches = vec![ms_patch];
    let rows = build_rows(
        &by_id,
        &maps(),
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: None,
            status_filter: None,
        }],
        &FilterParams::default().prepare(),
    );

    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!(
        r.first_seen_ts,
        Some(seconds as i64),
        "a millisecond value must be normalised, not stored raw"
    );
    assert_eq!(r.installed_ts, Some(seconds as i64));
    // And the date the wire renders beside it is derived from that timestamp, in
    // the format the frontend has always shown.
    let from_ts = Timestamp::from_second(r.first_seen_ts.unwrap()).unwrap();
    let wire = serde_json::to_value(r).expect("serialize row");
    assert_eq!(
        wire["firstSeenDate"].as_str().map(str::to_owned),
        fmt_dt(Some(from_ts)),
        "the sort timestamp and the displayed date must describe the same instant"
    );
    assert_eq!(wire["installedDate"], wire["firstSeenDate"]);
    assert_eq!(wire["firstSeenTs"], serde_json::json!(seconds as i64));
}

/// A current-feed status the crate does not know is counted pending by the
/// rollups (`is_pending`), so it must also be a row under the Pending selection —
/// it used to fall through the status filter, leaving a patch the Compliance sheet
/// counted and the Patches tab could not show. Its raw text is still displayed.
#[test]
fn an_unmapped_current_status_is_selected_as_pending_and_shown_raw() {
    let devices = [device(1, 10, "Windows Server 2022")];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let patches: Vec<Patch> = ["DEFERRED", "manual", "MANUAL", "REJECTED"]
        .iter()
        .enumerate()
        .map(|(i, status)| Patch {
            kb_number: Some(format!("KB{i}")),
            ..patch(1, status, "CRITICAL", None)
        })
        .collect();
    let rows_for = |statuses: &[&'static str]| -> Vec<String> {
        let allowed: HashSet<&'static str> = statuses.iter().copied().collect();
        let mut shown: Vec<String> = build_rows(
            &by_id,
            &maps(),
            &[PatchSource {
                records: &refs(&patches),
                type_label: "OS",
                status_override: Some(PatchStatus::Pending.api_value()),
                status_filter: Some(&allowed),
            }],
            &FilterParams::default().prepare(),
        )
        .iter()
        .map(|r| r.status.to_string())
        .collect();
        shown.sort();
        shown
    };

    assert_eq!(rows_for(&["MANUAL"]), ["DEFERRED", "PENDING", "manual"]);
    assert_eq!(rows_for(&["REJECTED"]), ["REJECTED"]);
    // The rows agree with the rollups' verdict, record for record.
    let pending = patches
        .iter()
        .filter(|p| is_pending(p.status.as_deref()))
        .count();
    assert_eq!(pending, rows_for(&["MANUAL"]).len());
}

#[test]
fn build_rows_resolves_names_and_applies_os_filter() {
    let d1 = device(1, 10, "Windows Server 2022");
    let d2 = device(2, 10, "Windows Server 2019");
    let by_id = HashMap::from([(1, &d1), (2, &d2)]);
    let patches = vec![
        patch(1, "PENDING", "CRITICAL", Some(5)),
        patch(2, "PENDING", "LOW", Some(5)),
    ];
    let maps = maps();
    let filter = FilterParams {
        os_name_contains: Some("2022".into()),
        ..Default::default()
    };
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: None,
            status_filter: None,
        }],
        &filter.prepare(),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(&*rows[0].organization, "Contoso");
    assert_eq!(rows[0].location.as_deref(), Some("HQ"));
    assert_eq!(rows[0].device_role.as_deref(), Some("Domain Controller"));
    assert_eq!(rows[0].patch_type, "OS");
}

/// The reported bug: a pending kernel update on a Linux device with nothing waiting
/// on a reboot yet exported as "Needs Reboot: No". The device flag stays the
/// device's; the patch's own estimate says the install will need one. A
/// third-party record never gets the estimate, and neither does a device whose
/// class patch management does not cover.
#[test]
fn a_pending_kernel_update_is_reboot_likely_on_a_device_with_no_reboot_pending() {
    let linux = Device {
        node_class: Some("LINUX_SERVER".into()),
        ..device(1, 10, "Ubuntu 22.04 LTS")
    };
    let switch = Device {
        node_class: Some("NMS_SWITCH".into()),
        ..device(3, 10, "Cisco IOS XE")
    };
    assert!(!linux.needs_reboot(), "device 1 reports no pending reboot");
    let by_id = HashMap::from([(1, &linux), (3, &switch)]);
    let named = |device_id: i64, name: &str| Patch {
        kb_number: None,
        name: Some(name.into()),
        ..patch(device_id, "MANUAL", "SECURITY", Some(2))
    };
    let os = vec![
        named(1, "linux-image-6.8.0-45-generic"),
        named(1, "linux-headers-6.8.0-45-generic"),
        named(3, "linux-image-6.8.0-45-generic"),
    ];
    let sw = vec![named(1, "linux-image-6.8.0-45-generic")];
    let rows = build_rows(
        &by_id,
        &maps(),
        &[
            PatchSource {
                records: &refs(&os),
                type_label: OS_TYPE_LABEL,
                status_override: None,
                status_filter: None,
            },
            PatchSource {
                records: &refs(&sw),
                type_label: SOFTWARE_TYPE_LABEL,
                status_override: None,
                status_filter: None,
            },
        ],
        &FilterParams::default().prepare(),
    );
    let estimates: Vec<(i64, &str, &str, bool, bool)> = rows
        .iter()
        .map(|r| {
            (
                r.device_id,
                r.patch_type,
                &*r.name,
                r.needs_reboot,
                r.reboot_expected == crate::model::RebootExpected::Likely,
            )
        })
        .collect();
    assert_eq!(
        estimates,
        [
            (1, "OS", "linux-image-6.8.0-45-generic", false, true),
            (1, "OS", "linux-headers-6.8.0-45-generic", false, false),
            (3, "OS", "linux-image-6.8.0-45-generic", false, false),
            (1, "SOFTWARE", "linux-image-6.8.0-45-generic", false, false),
        ]
    );
}

/// NinjaOne's vulnerability counts reach the summary under the vendor's keys, read
/// leniently; and a fleet where no device has any reads as no scan data, not as a
/// clean fleet.
#[test]
fn vulnerability_counts_merge_onto_the_inventory_unless_the_fleet_has_none() {
    let health = |id: i64, critical: serde_json::Value| -> crate::model::DeviceHealth {
        serde_json::from_value(serde_json::json!({
            "deviceId": id,
            "criticalVulnerabilityCount": critical,
            "highVulnerabilityCount": 2,
            "mediumVulnerabilityCount": null,
            "lowVulnerabilityCount": 0,
            "threatsCount": 0,
        }))
        .expect("a DeviceHealthSummary record decodes")
    };
    let mut devices = vec![
        device(1, 10, "Windows Server 2022"),
        device(2, 10, "Windows Server 2022"),
        device(3, 10, "Windows Server 2022"),
    ];
    crate::model::apply_health(
        &mut devices,
        vec![
            health(1, serde_json::json!(4)),
            // Not an integer: the count is absent, the record still reads.
            health(2, serde_json::json!("many")),
        ],
    );
    let counts: Vec<_> = devices.iter().map(|d| d.vulnerabilities).collect();
    assert_eq!(
        counts,
        [
            Some(crate::model::VulnCounts {
                critical: 4,
                high: 2,
                medium: 0,
                low: 0
            }),
            Some(crate::model::VulnCounts {
                critical: 0,
                high: 2,
                medium: 0,
                low: 0
            }),
            None,
        ]
    );
    let refs: Vec<&Device> = devices.iter().collect();
    let summaries = build_device_summaries(&refs, &[], None, &sla30(), &maps());
    assert_eq!(summaries[0].vulnerabilities.map(|v| v.critical), Some(4));

    let zero = |id: i64| crate::model::DeviceHealth {
        device_id: Some(id),
        critical_vulnerability_count: Some(0),
        high_vulnerability_count: Some(0),
        ..Default::default()
    };
    crate::model::apply_health(&mut devices, vec![zero(1), zero(2)]);
    assert!(
        devices.iter().all(|d| d.vulnerabilities.is_none()),
        "all zero is no scan data"
    );
}

/// NinjaOne's reboot reason reaches the device summary verbatim; a blank reason or
/// one for a device outside the inventory does not.
#[test]
fn reboot_reasons_merge_onto_the_inventory() {
    let mut devices = vec![
        device(1, 10, "Windows Server 2022"),
        device(2, 10, "Windows Server 2022"),
    ];
    crate::model::apply_health(
        &mut devices,
        vec![
            crate::model::DeviceHealth {
                device_id: Some(2),
                pending_reboot_reason: Some(" Windows Update ".into()),
                ..Default::default()
            },
            crate::model::DeviceHealth {
                device_id: Some(1),
                pending_reboot_reason: Some("  ".into()),
                ..Default::default()
            },
            crate::model::DeviceHealth {
                device_id: Some(99),
                pending_reboot_reason: Some("Orphan".into()),
                ..Default::default()
            },
        ],
    );
    assert_eq!(devices[0].pending_reboot_reason, None);
    assert_eq!(
        devices[1].pending_reboot_reason.as_deref(),
        Some("Windows Update")
    );
    let refs: Vec<&Device> = devices.iter().collect();
    let summaries = build_device_summaries(&refs, &[], None, &sla30(), &maps());
    let reason = |id: i64| {
        summaries
            .iter()
            .find(|d| d.device_id == id)
            .and_then(|d| d.reboot_reason.clone())
    };
    assert_eq!(reason(2).as_deref(), Some("Windows Update"));
    assert_eq!(reason(1), None);
}

#[test]
fn first_seen_filter_narrows_rows() {
    let d1 = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d1)]);
    let maps = maps();
    let patches = vec![
        patch(1, "PENDING", "CRITICAL", Some(2)), // first seen 2 days ago → kept
        patch(1, "PENDING", "CRITICAL", Some(100)), // first seen 100 days ago → dropped
    ];
    let cutoff = (Timestamp::now() - crate::model::days(10)).as_second();
    let filter = FilterParams {
        detected_after: Some(cutoff),
        ..Default::default()
    };
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: None,
            status_filter: None,
        }],
        &filter.prepare(),
    );
    assert_eq!(rows.len(), 1);
}

#[test]
fn node_class_filter_drops_patches_without_a_matched_device() {
    // The patch query isn't class-filtered server-side, so build_rows narrows
    // it to patches whose device is in the (class-filtered) device set.
    let d1 = device(1, 10, "Linux"); // matched the class → in the device map
    let by_id = HashMap::from([(1, &d1)]);
    let patches = vec![
        patch(1, "PENDING", "CRITICAL", Some(5)), // device 1 matched → kept
        patch(2, "PENDING", "CRITICAL", Some(5)), // device 2 not in set → dropped
    ];
    let maps = maps();
    let filter = FilterParams {
        node_classes: vec!["LINUX_SERVER".into()],
        ..Default::default()
    };
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: None,
            status_filter: None,
        }],
        &filter.prepare(),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].device_id, 1);
}

#[test]
fn install_source_applies_status_override() {
    let d1 = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d1)]);
    let mut p = patch(1, "PENDING", "CRITICAL", None);
    p.status = None;
    let patches = vec![p];
    let maps = maps();
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: Some("INSTALLED"),
            status_filter: None,
        }],
        &FilterParams::default().prepare(),
    );
    assert_eq!(&*rows[0].status, "INSTALLED");
}

#[test]
fn manual_status_matches_pending_filter_and_displays_as_pending() {
    use crate::model::PatchStatus;
    // The "Pending" status maps to NinjaOne's "MANUAL"; a MANUAL patch must pass
    // the Pending filter and render with a "PENDING" label.
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let maps = maps();
    let patches = vec![patch(1, "MANUAL", "CRITICAL", Some(1))];
    let pending_set = HashSet::from([PatchStatus::Pending.api_value()]);
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: None,
            status_filter: Some(&pending_set),
        }],
        &FilterParams::default().prepare(),
    );
    assert_eq!(rows.len(), 1, "a MANUAL patch matches the Pending filter");
    assert_eq!(&*rows[0].status, "PENDING", "MANUAL renders as PENDING");
}

#[test]
fn failed_filter_keeps_failed_installs_and_drops_installed() {
    use crate::model::PatchStatus;
    // FAILED is an install *result*: it comes from the install-history source
    // (which returns both INSTALLED and FAILED records), narrowed to the
    // requested install statuses. A FAILED-only query must keep the FAILED
    // record and drop the INSTALLED one — the bug was routing FAILED to the
    // current feed, where it never appears, so nothing was returned.
    let d1 = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d1)]);
    let maps = maps();
    let mut failed = patch(1, "FAILED", "CRITICAL", Some(1));
    failed.installed_timestamp =
        Some((Timestamp::now() - crate::model::days(1)).as_second() as f64);
    let installed = patch(1, "INSTALLED", "CRITICAL", Some(1));
    let patches = vec![failed, installed];
    let failed_set = HashSet::from([PatchStatus::Failed.api_value()]);
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: Some("INSTALLED"),
            status_filter: Some(&failed_set),
        }],
        &FilterParams::default().prepare(),
    );
    assert_eq!(rows.len(), 1, "only the FAILED install record is kept");
    assert_eq!(&*rows[0].status, "FAILED");
}

#[test]
fn install_filter_falls_back_to_override_for_missing_status() {
    use crate::model::PatchStatus;
    // An install record that omits its own status falls back to the source's
    // override (INSTALLED) for both matching and display, so an INSTALLED query
    // still keeps it.
    let d1 = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d1)]);
    let maps = maps();
    let mut p = patch(1, "INSTALLED", "CRITICAL", Some(1));
    p.status = None;
    let patches = vec![p];
    let installed_set = HashSet::from([PatchStatus::Installed.api_value()]);
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: Some("INSTALLED"),
            status_filter: Some(&installed_set),
        }],
        &FilterParams::default().prepare(),
    );
    assert_eq!(rows.len(), 1, "missing status falls back to the override");
    assert_eq!(&*rows[0].status, "INSTALLED");
}

/// `is_pending` is an exclude list. The allow list it replaced scored a device
/// whose only patch sat in the current feed as FAILED — or under any value the
/// crate had not anticipated — as compliant, which is the one direction this
/// predicate must never fail in.
#[test]
fn a_current_feed_record_is_pending_unless_rejected_or_installed() {
    for pending in [
        Some("MANUAL"),
        Some("APPROVED"),
        Some("FAILED"),
        Some("SOMETHING_NEW"),
        None,
    ] {
        assert!(is_pending(pending), "{pending:?} must count as pending");
    }
    assert!(!is_pending(Some("REJECTED")));
    assert!(!is_pending(Some("INSTALLED")));
}

/// The wire and row status vocabularies are both derived from `PatchStatus`, so
/// a status added to (or respelled in) the enum moves every reader with it. The
/// two spellings differ for Pending only — wire `MANUAL`, row `PENDING`, which is
/// also the enum's serialized name, the value the frontend's Status facet sends.
#[test]
fn row_and_wire_statuses_are_the_enums_vocabulary() {
    use crate::model::row_status;
    for s in PatchStatus::ALL {
        let wire = s.api_value();
        assert_eq!(
            PatchStatus::from_api_value(wire),
            Some(s),
            "{s:?} round-trips"
        );
        assert_eq!(display_status(Some(wire)), s.row_status(), "{s:?} on a row");
        assert_eq!(
            serde_json::to_value(s).unwrap(),
            s.row_status(),
            "{s:?} row spelling is the enum's own"
        );
        assert_eq!(
            wire == s.row_status(),
            s != PatchStatus::Pending,
            "{s:?}: only Pending is spelled differently on the wire"
        );
        assert_eq!(
            is_pending(Some(wire)),
            !matches!(s, PatchStatus::Rejected | PatchStatus::Installed),
            "{s:?} pending"
        );
        assert_eq!(
            approval_state(Some(wire)),
            match s {
                PatchStatus::Pending => Some(ApprovalState::Awaiting),
                PatchStatus::Approved => Some(ApprovalState::Approved),
                _ => None,
            },
            "{s:?} approval"
        );
    }
    for (constant, s) in [
        (row_status::REJECTED, PatchStatus::Rejected),
        (row_status::INSTALLED, PatchStatus::Installed),
        (row_status::FAILED, PatchStatus::Failed),
    ] {
        assert_eq!(constant, s.row_status());
    }
    assert_eq!(display_status(None), row_status::UNKNOWN);
    assert_eq!(display_status(Some("SOMETHING_NEW")), "SOMETHING_NEW");
    assert_eq!(
        PatchStatus::from_api_value("PENDING"),
        None,
        "not a wire value"
    );
}

/// The row join has to agree with the rollups about an untyped current-feed
/// record: the device summaries count it, so the Pending selection must show it.
/// `assemble_result` labels the current sources MANUAL for exactly this.
#[test]
fn an_untyped_current_record_is_a_pending_row_under_the_pending_override() {
    use crate::model::PatchStatus;
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let maps = maps();
    let mut untyped = patch(1, "MANUAL", "CRITICAL", Some(1));
    untyped.status = None;
    let patches = vec![untyped];
    let refs = refs(&patches);
    let summaries = summaries_for(&[&d], &refs, &sla30(), &maps);
    assert_eq!(summaries[0].pending_count, 1);

    let pending_set = HashSet::from([PatchStatus::Pending.api_value()]);
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs,
            type_label: "OS",
            status_override: Some(PatchStatus::Pending.api_value()),
            status_filter: Some(&pending_set),
        }],
        &FilterParams::default().prepare(),
    );
    assert_eq!(rows.len(), 1, "the record the rollups count is also a row");
    assert_eq!(&*rows[0].status, "PENDING");
}

#[test]
fn compliance_counts_compliant_and_aged_backlog() {
    let d1 = device(1, 10, "Windows Server 2022"); // has pending
    let d2 = device(2, 10, "Windows Server 2019"); // compliant
    let by_id = HashMap::from([(1, &d1), (2, &d2)]);
    let maps = maps();
    let current = vec![
        patch(1, "MANUAL", "CRITICAL", Some(45)), // pending (MANUAL), aged
        patch(1, "APPROVED", "IMPORTANT", Some(2)), // approved, fresh
    ];
    let summaries = summaries_for(&[&d1, &d2], &refs(&current), &sla30(), &maps);
    let buckets = build_compliance(&summaries, &refs(&current), &by_id, &maps, &sla30());
    assert_eq!(buckets.len(), 1);
    let b = &buckets[0];
    assert_eq!(b.devices_total, 2);
    assert_eq!(b.devices_fully_patched, 1);
    assert_eq!(b.urgent_pending, 2);
    assert_eq!(b.urgent_past_sla, 1);
    assert!((b.fully_patched_pct - 50.0).abs() < 1e-9);
}

/// The two halves of a compliance bucket must describe the *same* devices.
///
/// The device half already skipped offline devices; the patch half did not, so an
/// org whose devices were all offline produced a row reading "0 devices,
/// 100% compliant, 40 pending Critical/Important" — a full green bar drawn from
/// the backlog of the very devices the percentage refused to look at.
#[test]
fn an_excluded_devices_backlog_is_excluded_too() {
    let mut offline = device(1, 10, "Windows Server 2022");
    offline.offline = Some(true);
    let by_id = HashMap::from([(1, &offline)]);
    let maps = maps();
    let current = vec![
        patch(1, "MANUAL", "CRITICAL", Some(90)),
        patch(1, "APPROVED", "IMPORTANT", Some(90)),
    ];
    let summaries = summaries_for(&[&offline], &refs(&current), &sla30(), &maps);
    let buckets = build_compliance(&summaries, &refs(&current), &by_id, &maps, &sla30());
    assert!(
        buckets.is_empty(),
        "a bucket with no devices in it must not be emitted at all, \
         let alone one reporting 100% beside a backlog: {buckets:?}"
    );
}

/// A patch whose device isn't in the scoped inventory has no device to be
/// non-compliant, so it must not open a bucket of its own. It used to create an
/// `(unknown)` organization with zero devices and — via `pct()`'s empty-bucket
/// rule — 100% compliance.
#[test]
fn an_orphan_patch_does_not_invent_an_organization() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let maps = maps();
    let mut orphan = patch(1, "MANUAL", "CRITICAL", Some(90));
    orphan.device_id = Some(999); // not in the scoped inventory
    let current = vec![orphan];
    let summaries = summaries_for(&[&d], &refs(&current), &sla30(), &maps);
    let buckets = build_compliance(&summaries, &refs(&current), &by_id, &maps, &sla30());
    assert_eq!(buckets.len(), 1, "only the real organization: {buckets:?}");
    assert_eq!(buckets[0].urgent_pending, 0);
}

/// A current-feed record with no `status` is pending by construction — that feed
/// is defined as the patches with no installation attempt — and `status` is not a
/// required property. Dropping it understated the backlog and *raised* the
/// compliance percentage.
#[test]
fn a_current_patch_with_no_status_still_counts_as_pending() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let maps = maps();
    let mut untyped = patch(1, "MANUAL", "CRITICAL", Some(75));
    untyped.status = None;
    let current = vec![untyped];
    let summaries = summaries_for(&[&d], &refs(&current), &sla30(), &maps);
    assert_eq!(summaries[0].pending_count, 1);
    let buckets = build_compliance(&summaries, &refs(&current), &by_id, &maps, &sla30());
    assert_eq!(buckets[0].devices_fully_patched, 0);
    assert_eq!(buckets[0].urgent_pending, 1);
    // 75 days old → the "61-90 days" bucket.
    assert_eq!(
        build_age_buckets(&refs(&current), &by_id, Timestamp::now())[2].count,
        1
    );
}

/// Rounding must never manufacture a clean fleet.
#[test]
fn a_compliance_percentage_never_rounds_up_to_a_hundred() {
    assert_eq!(format_pct(100.0), "100.0%");
    assert_eq!(format_pct(99.96), "99.9%");
    assert_eq!(format_pct(99.9), "99.9%");
    assert_eq!(format_pct(94.64), "94.6%");
    assert_eq!(format_pct(87.5), "87.5%");
    assert_eq!(format_pct(0.04), "0.0%");
    // Same rule, same value, in the workbook's number cell.
    let cell = |pct| match pct_cell(pct) {
        TableCell::Number(n) => n,
        _ => unreachable!("pct_cell always yields a number"),
    };
    assert!((cell(100.0) - 100.0).abs() < 1e-9);
    assert!((cell(99.99) - 99.9).abs() < 1e-9);
}

#[test]
fn compliance_excludes_offline_devices_from_the_denominator() {
    let online = device(1, 10, "Windows Server 2022"); // online, has a pending patch
    let mut offline = device(2, 10, "Windows Server 2019");
    offline.offline = Some(true); // offline → unknown, must not count
    let by_id = HashMap::from([(1, &online), (2, &offline)]);
    let maps = maps();
    let current = vec![patch(1, "MANUAL", "CRITICAL", Some(1))];
    let summaries = summaries_for(&[&online, &offline], &refs(&current), &sla30(), &maps);
    let buckets = build_compliance(&summaries, &refs(&current), &by_id, &maps, &sla30());
    assert_eq!(buckets.len(), 1);
    let b = &buckets[0];
    assert_eq!(
        b.devices_total, 1,
        "offline device excluded from denominator"
    );
    assert_eq!(
        b.devices_fully_patched, 0,
        "the online device has a pending patch"
    );
}

#[test]
fn compliance_by_os_groups_devices_and_patches_by_os() {
    let d1 = device(1, 10, "Windows Server 2022"); // pending → not compliant
    let d2 = device(2, 10, "Windows 11 Pro"); // no pending → compliant
    let by_id = HashMap::from([(1, &d1), (2, &d2)]);
    let maps = maps();
    let current = vec![patch(1, "MANUAL", "CRITICAL", Some(45))]; // aged, on d1
    let summaries = summaries_for(&[&d1, &d2], &refs(&current), &sla30(), &maps);
    let buckets = build_compliance_by_os(&summaries, &refs(&current), &by_id, &sla30());
    assert_eq!(buckets.len(), 2, "one bucket per distinct OS");
    // Sorted by OS name (case-insensitive): "Windows 11 Pro" before "Windows Server 2022".
    let win11 = &buckets[0];
    assert_eq!(win11.os, "Windows 11 Pro");
    assert_eq!(win11.devices_total, 1);
    assert_eq!(win11.devices_fully_patched, 1);
    assert_eq!(win11.urgent_pending, 0);
    assert!((win11.fully_patched_pct - 100.0).abs() < 1e-9);
    let server = &buckets[1];
    assert_eq!(server.os, "Windows Server 2022");
    assert_eq!(server.devices_total, 1);
    assert_eq!(
        server.devices_fully_patched, 0,
        "the device has a pending patch"
    );
    assert_eq!(server.urgent_pending, 1);
    assert_eq!(
        server.urgent_past_sla, 1,
        "first seen 45d ago, past the 30d SLA"
    );
}

#[test]
fn query_summary_trims_to_first_page_and_reboot_subset() {
    // Two rows, two devices (one needing reboot). A first page of 1 keeps a
    // single row but reports the true total; only the reboot device is carried.
    let d1 = device(1, 10, "Windows Server 2022"); // id 1 → needs_reboot = false
    let d2 = device(2, 10, "Windows Server 2019"); // id 2 → needs_reboot = true
    let by_id = HashMap::from([(1, &d1), (2, &d2)]);
    let maps = maps();
    let patches = vec![
        patch(1, "MANUAL", "CRITICAL", Some(1)),
        patch(2, "MANUAL", "CRITICAL", Some(1)),
    ];
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: None,
            status_filter: None,
        }],
        &FilterParams::default().prepare(),
    );
    let devices = summaries_for(&[&d1, &d2], &refs(&patches), &sla30(), &maps);
    let compliance = build_compliance(&devices, &refs(&patches), &by_id, &maps, &sla30());
    let result = QueryResult {
        rows,
        devices,
        compliance_total: ComplianceBucket::total(&compliance),
        uncounted_orgs: Vec::new(),
        compliance,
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
        devices_total: 2,
        devices_offline: 0,
        devices_unpatchable: 0,
        patch_families: PatchFamilies {
            os: true,
            software: true,
        },
        scope: Default::default(),
        changes: Default::default(),
        sla_aged_from_release: 0,
        generated_at: "2026-01-01 00:00 UTC".into(),
        data_fetched_at: "2026-01-01 00:00 UTC".into(),
        exploit_data: Default::default(),
    };

    let summary = QuerySummary::from_result(&result, 1);
    assert_eq!(
        summary.rows.len(),
        1,
        "first page is capped at `first_page`"
    );
    assert_eq!(summary.rows_total, 2, "total reflects the full row set");
    assert_eq!(
        summary.reboot_devices.len(),
        1,
        "only the needs-reboot device is carried"
    );
    assert!(summary.reboot_devices.iter().all(|d| d.needs_reboot));
    assert_eq!(summary.devices_total, 2);

    // The IPC contract is camelCase, same as QueryResult.
    let json = serde_json::to_string(&summary).expect("serialize QuerySummary");
    for key in ["\"rowsTotal\"", "\"rebootDevices\"", "\"devicesTotal\""] {
        assert!(json.contains(key), "missing {key} in {json}");
    }
}

#[test]
fn unmapped_org_and_missing_device_fall_back_to_placeholders() {
    let maps = maps(); // only org 10 ("Contoso") is mapped
    // Device 1 belongs to org 999, which is absent from the lookup map.
    let d1 = device(1, 999, "Windows Server 2022");
    let devices = [d1];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    // One patch on the unmapped-org device, one on a device id not in inventory.
    let patches = vec![
        patch(1, "MANUAL", "CRITICAL", Some(1)),
        patch(404, "MANUAL", "CRITICAL", Some(1)),
    ];
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: None,
            status_filter: None,
        }],
        &FilterParams::default().prepare(),
    );

    assert_eq!(rows.len(), 2);
    let mapped = rows.iter().find(|r| r.device_id == 1).unwrap();
    assert_eq!(
        &*mapped.organization, "(unknown)",
        "an org id absent from the lookup map renders as (unknown)"
    );
    assert_eq!(&*mapped.device_name, "srv1");
    let orphan = rows.iter().find(|r| r.device_id == 404).unwrap();
    assert_eq!(
        &*orphan.device_name, "(unknown)",
        "a patch for a device not in inventory has no resolvable name"
    );
    assert_eq!(&*orphan.organization, "(unknown)");
}

/// Rows that report the same value must *share* it, not each own a copy.
///
/// This is the whole point of the interner, and it is invisible in every other
/// assertion — a row set that duplicated every string would satisfy all of them
/// while costing the cached result an allocation per field per row. On a fleet
/// where one patch is missing from thousands of devices, and every device in an
/// org repeats its org name, that difference is most of the result's memory.
#[test]
fn rows_share_one_allocation_per_distinct_string() {
    let maps = maps();
    let devices = [device(1, 10, "Windows Server 2022")];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    // The same device and the same patch identity, twice.
    let patches = vec![
        patch(1, "MANUAL", "CRITICAL", Some(1)),
        patch(1, "MANUAL", "CRITICAL", Some(1)),
    ];
    let rows = build_rows(
        &by_id,
        &maps,
        &[PatchSource {
            records: &refs(&patches),
            type_label: "OS",
            status_override: None,
            status_filter: None,
        }],
        &FilterParams::default().prepare(),
    );
    assert_eq!(rows.len(), 2);
    let (a, b) = (&rows[0], &rows[1]);
    for (what, x, y) in [
        ("organization", &a.organization, &b.organization),
        ("device_name", &a.device_name, &b.device_name),
        ("name", &a.name, &b.name),
        ("status", &a.status, &b.status),
    ] {
        assert!(
            Arc::ptr_eq(x, y),
            "`{what}` must be one shared allocation across rows, not a copy each"
        );
    }
    assert!(Arc::ptr_eq(
        a.os_name.as_ref().unwrap(),
        b.os_name.as_ref().unwrap()
    ));
}

#[test]
fn empty_inputs_yield_no_rows_or_compliance() {
    let maps = maps();
    let by_id: HashMap<i64, &Device> = HashMap::new();
    let rows = build_rows(&by_id, &maps, &[], &FilterParams::default().prepare());
    assert!(rows.is_empty());
    let compliance = build_compliance(&[], &[], &by_id, &maps, &sla30());
    assert!(compliance.is_empty());
}

/// The sentence every compliance surface prints beside its percentages. It has to
/// name both things a bare percentage hides: the excluded devices and the patch
/// families actually counted.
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
    // Neither family must read as an incomplete scope, not a silent whole-backlog
    // claim: it is what a missing `patchFamilies` on the wire defaults to in `web-rs`.
    let neither = PatchFamilies {
        os: false,
        software: false,
    };
    assert!(compliance_scope_note(0, 0, neither).contains("no patch families"));
}

/// A switch, a printer or a hypervisor is online and carries no patch records,
/// so under the offline-only exclusion it scored *compliant* — a fleet of one
/// server with a backlog and one switch read 50%, and with no OS-type facet the
/// by-OS table opened an "(unknown)" bucket at 100%. The device stays in
/// `devices_total` (it is in scope) and is named in the scope note instead.
#[test]
fn devices_ninjaone_cannot_patch_are_excluded_from_every_fleet_health_rollup() {
    let server = device(1, 10, "Windows Server 2022");
    let mut switch = device(2, 10, "Cisco IOS");
    switch.node_class = Some("NMS_SWITCH".into());
    let mut unclassed = device(3, 10, "Windows 11");
    unclassed.node_class = None;
    let devices = [server, switch, unclassed];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let maps = maps();
    let patches = vec![patch(1, "MANUAL", "CRITICAL", Some(5))];
    let refs = refs(&patches);
    let summaries = summaries_for(&devices.iter().collect::<Vec<_>>(), &refs, &sla30(), &maps);

    let compliance = build_compliance(&summaries, &refs, &by_id, &maps, &sla30());
    let org = &compliance[0];
    assert_eq!(
        org.devices_total, 2,
        "the server and the unclassed device count; the switch does not"
    );
    assert_eq!(
        org.devices_fully_patched, 1,
        "only the unclassed device is clean"
    );

    let by_os = build_compliance_by_os(&summaries, &refs, &by_id, &sla30());
    assert!(
        by_os.iter().all(|b| b.os != "Cisco IOS"),
        "the switch opens no by-OS bucket: {by_os:?}"
    );
    assert!(rollup_device(&by_id, Some(2)).is_none());
    assert!(
        rollup_device(&by_id, Some(3)).is_some(),
        "no class = nothing to prove it out on"
    );
}

fn sortable_row(device: &str, sev_rank: u8, installed_ts: Option<i64>) -> PatchRow {
    PatchRow {
        severity_rank: sev_rank,
        ..failed_row(1, device, "KB1", installed_ts)
    }
}

/// A row on `device`, carrying `name`/`kb` so grouping can be exercised both ways.
fn group_row(device_id: i64, device: &str, kb: Option<&str>, name: &str, rank: u8) -> PatchRow {
    PatchRow {
        device_id,
        device_name: device.into(),
        kb: kb.map(Into::into),
        name: name.into(),
        severity_rank: rank,
        patch_type: if kb.is_some() { "OS" } else { "SOFTWARE" },
        ..failed_row(device_id, device, "KB1", None)
    }
}

/// A third-party row on `device` carrying `product` as its `productIdentifier`.
fn product_row(
    device_id: i64,
    device: &str,
    title: &str,
    product: Option<&str>,
    rank: u8,
) -> PatchRow {
    PatchRow {
        product_identifier: product.map(Into::into),
        ..group_row(device_id, device, None, title, rank)
    }
}

/// The trailing version is what makes every Chrome build its own title; it goes,
/// and only it. A bare number stays — "Office 2016" and "Java 8 Update 451" are
/// names, not versions — and a title that is only a version is not emptied.
#[test]
fn a_trailing_version_token_is_stripped_and_nothing_else() {
    for (title, want) in [
        ("Google Chrome 141.0.7390.55", "Google Chrome"),
        ("Mozilla Firefox 140.0", "Mozilla Firefox"),
        ("7-Zip 24.09", "7-Zip"),
        ("Notepad++ 8.7.6", "Notepad++"),
        ("OpenSSL 3.0.16-1ubuntu1", "OpenSSL"),
        ("Zoom Workplace (64-bit) v6.4.3", "Zoom Workplace (64-bit)"),
        ("OpenSSL 3.0.16 (libssl)", "OpenSSL 3.0.16 (libssl)"),
        ("Microsoft Office 2016", "Microsoft Office 2016"),
        ("Java 8 Update 451", "Java 8 Update 451"),
        ("1.2.3", "1.2.3"),
        ("  Slack  4.41.105 ", "Slack"),
        ("", ""),
    ] {
        assert_eq!(strip_version_token(title), want, "{title:?}");
    }
}

/// The label is the most common version-free title, and ties resolve the same
/// way whatever order the rows arrived in.
#[test]
fn a_product_label_is_the_most_common_version_free_title() {
    assert_eq!(
        product_display_name([
            ("Google Chrome 138", 5),
            ("Google Chrome 141.0.7390.55", 3),
            ("Google Chrome 141.0.7390.66", 4),
        ]),
        "Google Chrome",
        "3 + 4 rows strip to one name and outvote the 5 that do not strip"
    );
    let forward = product_display_name([("Beta Tool 1.0", 2), ("alpha tool 2.0", 2)]);
    let reverse = product_display_name([("alpha tool 2.0", 2), ("Beta Tool 1.0", 2)]);
    assert_eq!(forward, reverse);
    assert_eq!(
        forward, "alpha tool",
        "a tie goes to the case-insensitive first"
    );
    assert_eq!(product_display_name([]), "");
}

/// Grouping by product folds every version of a third-party product into one
/// group labelled with the product's name, and leaves everything without a
/// product — OS patches, and a software record missing its identifier — keyed
/// exactly as grouping by patch keys it.
#[test]
fn build_groups_by_product_folds_versions_and_falls_back_to_the_patch_key() {
    let rows = vec![
        product_row(
            1,
            "web-01",
            "Google Chrome 141.0.7390.55",
            Some("chrome"),
            3,
        ),
        product_row(
            2,
            "web-02",
            "Google Chrome 141.0.7390.66",
            Some("chrome"),
            5,
        ),
        product_row(
            3,
            "web-03",
            "Google Chrome 141.0.7390.66",
            Some("chrome"),
            3,
        ),
        product_row(1, "web-01", "7-Zip 24.09", Some("7zip"), 2),
        product_row(2, "web-02", "Legacy Tool 1.0", None, 2),
        group_row(1, "web-01", Some("KB1"), "Cumulative Update", 7),
    ];
    let groups = build_groups(&rows, GroupBy::Product);
    assert_eq!(
        groups.len(),
        4,
        "chrome, 7-Zip, the id-less tool and the KB"
    );

    let chrome = groups
        .iter()
        .find(|g| &*g.label == "Google Chrome")
        .expect("a group named for the product, not a version");
    assert_eq!(chrome.sublabel.as_deref(), Some("2 versions"));
    assert_eq!((chrome.rows, chrome.devices), (3, 3));
    assert_eq!(chrome.severity_rank, 5, "the worst member's severity");

    let zip = groups.iter().find(|g| &*g.label == "7-Zip").expect("7-Zip");
    assert_eq!(zip.sublabel, None, "one version needs no count");

    // The fallbacks are indistinguishable from their by-patch groups.
    let by_patch = build_groups(&rows, GroupBy::Patch);
    for fallback in [&rows[4], &rows[5]] {
        let key = group_key(fallback, GroupBy::Product);
        assert_eq!(key, group_key(fallback, GroupBy::Patch));
        let a = groups
            .iter()
            .find(|g| g.key == key)
            .expect("product-mode group");
        let b = by_patch
            .iter()
            .find(|g| g.key == key)
            .expect("patch-mode group");
        assert_eq!(
            (&a.label, &a.sublabel, a.rows),
            (&b.label, &b.sublabel, b.rows)
        );
    }
}

/// The prune's probe answers once per device asked, in order: which ticked keys
/// still name a row (in the probe's order, no repeats), the device's offline and
/// reboot flags, and `in_scope: false` for a device the result does not hold.
#[test]
fn selection_status_answers_each_probe_from_the_cache() {
    let rows = vec![
        group_row(1, "web-01", Some("KB1"), "Cumulative Update", 7),
        group_row(2, "web-02", Some("KB1"), "Cumulative Update", 7),
        group_row(1, "web-01", Some("KB2"), "Security Update", 6),
    ];
    let device = |id: i64, offline: bool, needs_reboot: bool| DeviceSummary {
        device_id: id,
        device_name: format!("web-0{id}"),
        organization: "Org".into(),
        location: None,
        device_role: None,
        os_name: None,
        node_class: None,
        needs_reboot,
        reboot_reason: None,
        pending_count: 0,
        offline,
        rollup_scope: RollupScope::Included,
        pending_by_severity: SeverityCounts::default(),
        past_sla: 0,
        urgent_past_sla: 0,
        failed_installs: None,
        last_contact: None,
        last_contact_ts: None,
        vulnerabilities: None,
    };
    let devices = vec![device(1, true, false), device(2, false, true)];
    let key = |row: &PatchRow| {
        let mut k = String::new();
        write_selection_key(row, &mut k);
        k
    };
    let kb2 = key(&rows[2]);
    let kb1 = key(&rows[0]);
    let gone = "OS\u{1f}KB9\u{1f}Gone".to_string();
    let probes = vec![
        SelectionProbe {
            device_id: 1,
            keys: vec![kb2.clone(), gone.clone(), kb1.clone(), kb2.clone()],
        },
        SelectionProbe {
            device_id: 2,
            keys: Vec::new(),
        },
        SelectionProbe {
            device_id: 9,
            keys: vec![kb1.clone()],
        },
        SelectionProbe {
            device_id: 1,
            keys: vec![gone],
        },
    ];

    let status = selection_status(&rows, &devices, &probes);

    assert_eq!(
        status.iter().map(|s| s.device_id).collect::<Vec<_>>(),
        vec![1, 2, 9],
        "one answer per device, in probe order"
    );
    assert_eq!(status[0].present, vec![kb2, kb1], "probe order, no repeats");
    assert!(status[0].in_scope && status[0].offline && !status[0].needs_reboot);
    assert!(status[1].in_scope && status[1].needs_reboot && status[1].present.is_empty());
    assert!(!status[2].in_scope && status[2].present.is_empty());
}

/// The backend's selection key is the frontend's `util::patch_key`:
/// `(patch type, KB, name)` joined by U+001F, an absent KB as empty.
#[test]
fn the_selection_key_is_type_kb_and_name() {
    let mut key = String::new();
    write_selection_key(&group_row(1, "a", Some("KB1"), "CU", 7), &mut key);
    assert_eq!(key, "OS\u{1f}KB1\u{1f}CU");
    write_selection_key(&group_row(1, "a", None, "Chrome", 4), &mut key);
    assert_eq!(
        key, "SOFTWARE\u{1f}\u{1f}Chrome",
        "the buffer is cleared first"
    );
}

/// A product key is two fields and a patch key three, so neither can pass for
/// the other; and in product mode a row that has a product belongs only to its
/// product group, even beside an id-less row with identical fields.
#[test]
fn product_members_partition_the_rows_and_keys_cannot_cross_modes() {
    let rows = vec![
        product_row(1, "web-01", "Tool 1.0", Some("tool"), 2),
        product_row(2, "web-02", "Tool 1.0", None, 2),
        product_row(3, "web-03", "Tool 1.1", Some("tool"), 2),
        group_row(1, "web-01", Some("KB1"), "Cumulative Update", 7),
    ];
    let groups = build_groups(&rows, GroupBy::Product);
    let mut seen = 0;
    for g in &groups {
        let members = group_member_page(&rows, GroupBy::Product, &g.key, 0, 100);
        assert_eq!(members.len(), g.rows, "{:?}", g.key);
        seen += members.len();
    }
    assert_eq!(
        seen,
        rows.len(),
        "every row in exactly one product-mode group"
    );

    let product_key = group_key(&rows[0], GroupBy::Product);
    assert!(
        group_member_page(&rows, GroupBy::Patch, &product_key, 0, 100).is_empty(),
        "a product key means nothing to the by-patch view"
    );
    let tool = group_member_page(&rows, GroupBy::Product, &product_key, 0, 100);
    assert_eq!(
        tool.iter().map(|r| r.device_id).collect::<Vec<_>>(),
        vec![1, 3]
    );
}

/// The join carries the vendor's `productIdentifier` onto the row, from a record
/// shaped exactly as `DeviceSoftwarePatch` is — and shares it like the other
/// repeated strings.
#[test]
fn a_software_rows_product_identifier_survives_the_join() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let patches: Vec<Patch> = [
        crate::model::software_patch_json(
            1,
            "uuid-chrome",
            "Google Chrome 141.0.7390.55",
            "high",
            "MANUAL",
        ),
        crate::model::software_patch_json(
            1,
            "uuid-chrome",
            "Google Chrome 141.0.7390.66",
            "high",
            "MANUAL",
        ),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).expect("a DeviceSoftwarePatch deserializes"))
    .collect();
    let rows = build_rows(
        &by_id,
        &maps(),
        &[PatchSource {
            records: &refs(&patches),
            type_label: "SOFTWARE",
            status_override: None,
            status_filter: None,
        }],
        &FilterParams::default().prepare(),
    );
    assert_eq!(rows.len(), 2);
    let ids: Vec<Option<&str>> = rows
        .iter()
        .map(|r| r.product_identifier.as_deref())
        .collect();
    assert_eq!(ids, vec![Some("uuid-chrome"), Some("uuid-chrome")]);
    assert!(Arc::ptr_eq(
        rows[0].product_identifier.as_ref().unwrap(),
        rows[1].product_identifier.as_ref().unwrap()
    ));
    let groups = build_groups(&rows, GroupBy::Product);
    assert_eq!(groups.len(), 1);
    assert_eq!(&*groups[0].label, "Google Chrome");
}

#[test]
fn build_groups_by_device_rolls_up_rows_and_worst_severity() {
    let rows = vec![
        group_row(1, "web-01", Some("KB1"), "Cumulative Update", 3),
        group_row(1, "web-01", None, "Google Chrome 138", 7),
        group_row(2, "web-02", Some("KB1"), "Cumulative Update", 4),
    ];
    let groups = build_groups(&rows, GroupBy::Device);
    assert_eq!(groups.len(), 2, "one group per device");

    // Highest severity in the group wins, so a collapsed row still reads as
    // urgent as its worst member — and that ordering puts web-01 first.
    assert_eq!(&*groups[0].label, "web-01");
    assert_eq!(groups[0].severity_rank, 7);
    assert_eq!(groups[0].rows, 2);
    assert_eq!(groups[0].devices, 1, "a device group is exactly one device");
    assert_eq!(groups[0].device_id, Some(1));
    assert_eq!(&*groups[1].label, "web-02");
}

#[test]
fn build_groups_by_patch_leads_with_severity() {
    let rows = vec![
        // A critical patch on one device...
        group_row(1, "web-01", Some("KB9"), "Rare Critical", 7),
        // ...versus a less severe one missing on three.
        group_row(1, "web-01", None, "Google Chrome 138", 3),
        group_row(2, "web-02", None, "Google Chrome 138", 3),
        group_row(3, "web-03", None, "Google Chrome 138", 3),
    ];
    let groups = build_groups(&rows, GroupBy::Patch);
    assert_eq!(groups.len(), 2);
    // Severity leads: "critical on 1" outranks "missing on 3 machines".
    assert_eq!(&*groups[0].label, "Rare Critical");
    assert_eq!(groups[0].sublabel.as_deref(), Some("KB9"));
    assert_eq!(groups[0].device_id, None, "a patch group spans devices");
    assert_eq!(&*groups[1].label, "Google Chrome 138");
    assert_eq!(groups[1].devices, 3);
    assert_eq!(groups[1].rows, 3);
    assert_eq!(
        groups[1].sublabel, None,
        "third-party patches carry no KB, so the sublabel stays empty"
    );
}

/// A group fixing an exploited vulnerability leads even a more severe one, under
/// either patch grouping; a device group says so but keeps its own order.
#[test]
fn build_groups_by_patch_leads_with_exploited() {
    let mut rows = vec![
        group_row(1, "web-01", Some("KB1"), "Critical Update", 7),
        group_row(1, "web-01", Some("KB2"), "Exploited Update", 5),
        group_row(2, "web-02", Some("KB2"), "Exploited Update", 5),
    ];
    rows[1].exploited_cves = Some("CVE-2026-0001".into());
    for group_by in [GroupBy::Patch, GroupBy::Product] {
        let groups = build_groups(&rows, group_by);
        let labels: Vec<&str> = groups.iter().map(|g| &*g.label).collect();
        assert_eq!(
            labels,
            ["Exploited Update", "Critical Update"],
            "{group_by:?}"
        );
        assert!(groups[0].exploited && !groups[1].exploited);
    }
    let by_device = build_groups(&rows, GroupBy::Device);
    assert!(
        by_device
            .iter()
            .find(|g| &*g.label == "web-01")
            .unwrap()
            .exploited
    );
    assert!(
        !by_device
            .iter()
            .find(|g| &*g.label == "web-02")
            .unwrap()
            .exploited
    );
}

/// Within one severity the wider group comes first, under either patch grouping.
#[test]
fn build_groups_by_patch_breaks_a_severity_tie_on_blast_radius() {
    let rows = vec![
        group_row(1, "web-01", Some("KB1"), "Narrow Update", 5),
        group_row(1, "web-01", Some("KB2"), "Wide Update", 5),
        group_row(2, "web-02", Some("KB2"), "Wide Update", 5),
    ];
    let groups = build_groups(&rows, GroupBy::Patch);
    let labels: Vec<&str> = groups.iter().map(|g| &*g.label).collect();
    assert_eq!(labels, ["Wide Update", "Narrow Update"]);
}

/// A product group is ordered by its worst version's severity, not its width.
#[test]
fn build_groups_by_product_leads_with_severity() {
    let rows = vec![
        product_row(1, "web-01", "Notepad++ 8.8.1", Some("npp"), 3),
        product_row(2, "web-02", "Notepad++ 8.8.1", Some("npp"), 3),
        product_row(3, "web-03", "Notepad++ 8.8.2", Some("npp"), 3),
        product_row(
            1,
            "web-01",
            "Google Chrome 141.0.7390.55",
            Some("chrome"),
            3,
        ),
        product_row(
            2,
            "web-02",
            "Google Chrome 141.0.7390.66",
            Some("chrome"),
            6,
        ),
    ];
    let groups = build_groups(&rows, GroupBy::Product);
    let labels: Vec<&str> = groups.iter().map(|g| &*g.label).collect();
    assert_eq!(labels, ["Google Chrome", "Notepad++"]);
    assert_eq!(
        groups[0].severity_rank, 6,
        "the worst version ranks the group"
    );
    assert_eq!(groups[1].devices, 3);
}

/// The matcher reimplements `group_key`'s encoding, so the two must agree for
/// every row and both groupings — otherwise expanding a group silently returns
/// the wrong members (or none).
#[test]
fn group_key_and_matcher_agree() {
    let rows = vec![
        group_row(1, "web-01", Some("KB1"), "Cumulative Update", 5),
        group_row(2, "web-02", Some("KB1"), "Cumulative Update", 5),
        group_row(1, "web-01", None, "Google Chrome 138", 3),
        group_row(3, "db-01", Some("KB2"), "Security Update", 7),
    ];
    let rows: Vec<PatchRow> = rows
        .into_iter()
        .chain([
            product_row(
                1,
                "web-01",
                "Google Chrome 141.0.7390.55",
                Some("chrome"),
                3,
            ),
            product_row(
                2,
                "web-02",
                "Google Chrome 141.0.7390.66",
                Some("chrome"),
                3,
            ),
            product_row(2, "web-02", "Google Chrome 138", None, 3),
        ])
        .collect();
    for group_by in [GroupBy::Device, GroupBy::Patch, GroupBy::Product] {
        for row in &rows {
            let key = group_key(row, group_by);
            let matcher = GroupKeyMatcher::new(group_by, &key);
            for other in &rows {
                assert_eq!(
                    matcher.matches(other),
                    group_key(other, group_by) == key,
                    "matcher disagreed with group_key for {:?} on {:?}",
                    other.name,
                    group_by
                );
            }
        }
    }
}

/// A key the frontend echoed back from a previous result must match nothing
/// rather than panicking or matching everything.
#[test]
fn an_unparseable_group_key_matches_nothing() {
    let rows = [
        group_row(1, "web-01", Some("KB1"), "Cumulative Update", 5),
        group_row(2, "web-02", None, "Google Chrome 138", 3),
    ];
    for (group_by, key) in [
        (GroupBy::Device, "not-a-number"),
        (GroupBy::Patch, "too\u{1f}few"),
        (GroupBy::Patch, "a\u{1f}b\u{1f}c\u{1f}d"),
    ] {
        let matcher = GroupKeyMatcher::new(group_by, key);
        assert!(
            !rows.iter().any(|r| matcher.matches(r)),
            "{key:?} must match nothing under {group_by:?}"
        );
    }
}

#[test]
fn group_members_returns_only_that_groups_rows() {
    let rows = vec![
        group_row(1, "web-01", Some("KB1"), "Cumulative Update", 5),
        group_row(2, "web-02", Some("KB1"), "Cumulative Update", 5),
        group_row(1, "web-01", None, "Google Chrome 138", 3),
    ];
    // A patch group's members are the affected devices...
    let key = group_key(&rows[0], GroupBy::Patch);
    let members = group_member_page(&rows, GroupBy::Patch, &key, 0, 10);
    assert_eq!(members.len(), 2);
    assert!(members.iter().all(|r| &*r.name == "Cumulative Update"));

    // ...and a device group's members are that device's patches.
    let key = group_key(&rows[0], GroupBy::Device);
    let members = group_member_page(&rows, GroupBy::Device, &key, 0, 10);
    assert_eq!(members.len(), 2);
    assert!(members.iter().all(|r| r.device_id == 1));

    // Paging and a stale/unknown key both behave.
    assert_eq!(
        group_member_page(&rows, GroupBy::Device, &key, 1, 10).len(),
        1
    );
    assert!(group_member_page(&rows, GroupBy::Device, "nope", 0, 10).is_empty());
}

#[test]
fn group_keys_cannot_collide_across_distinct_patches() {
    // The key joins patch_type/kb/name; a name containing the joiner would
    // otherwise be able to impersonate another group's key.
    let a = group_row(1, "web-01", Some("KB1"), "Update", 5);
    let b = group_row(1, "web-01", None, "KB1\u{1f}Update", 5);
    assert_ne!(group_key(&a, GroupBy::Patch), group_key(&b, GroupBy::Patch));
}

#[test]
fn group_page_slices_and_reports_the_total() {
    let rows: Vec<PatchRow> = (1..=5)
        .map(|i| group_row(i, &format!("srv{i}"), Some("KB1"), "Cumulative Update", 5))
        .collect();
    let all = build_groups(&rows, GroupBy::Device);
    let page = slice_groups(&all, 2, 2);
    assert_eq!(page.total, 5, "total counts every group, not the page");
    assert_eq!(page.groups.len(), 2);
    assert!(
        slice_groups(&all, 99, 2).groups.is_empty(),
        "an offset past the end is an empty page, not a panic"
    );
    assert_eq!(
        slice_groups(&all, 99, 2).total,
        5,
        "and the total still describes the whole grouping"
    );
}

/// The key sort must land on exactly the order the stable comparator it replaced
/// produced: severity descending, then organization and device case-insensitively,
/// with ties — including names that differ only in case — kept in join order.
#[test]
fn the_canonical_sort_matches_the_stable_comparator_it_replaced() {
    let orgs = ["Acme", "ACME", "beta", "Beta Corp", "acme"];
    let devices = ["web-01", "WEB-01", "db", "Db", "app"];
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let rows: Vec<PatchRow> = (0..2_000)
        .map(|i| {
            let r = next();
            PatchRow {
                organization: orgs[(r % 5) as usize].into(),
                severity_rank: ((r >> 8) % 4) as u8,
                // `name` is unique per row, so it identifies where each row went.
                name: format!("row-{i}").into(),
                ..group_row(i, devices[((r >> 16) % 5) as usize], Some("KB1"), "x", 0)
            }
        })
        .collect();

    let mut expected = rows.clone();
    expected.sort_by(|a, b| {
        b.severity_rank
            .cmp(&a.severity_rank)
            .then_with(|| cmp_ci(&a.organization, &b.organization))
            .then_with(|| cmp_ci(&a.device_name, &b.device_name))
    });
    let mut actual = rows;
    sort_canonical(&mut actual);

    let names = |rows: &[PatchRow]| rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&actual), names(&expected));
}

#[test]
fn the_canonical_sort_handles_empty_and_single_row_sets() {
    let mut none: Vec<PatchRow> = Vec::new();
    sort_canonical(&mut none);
    assert!(none.is_empty());
    let mut one = vec![failed_row(1, "srv1", "KB1", None)];
    sort_canonical(&mut one);
    assert_eq!(&*one[0].device_name, "srv1");
}

#[test]
fn page_rows_without_sort_matches_cache_order() {
    let rows: Vec<PatchRow> = (0..5)
        .map(|i| failed_row(i, &format!("srv{i}"), "KB1", None))
        .collect();
    let page = sorted_page(&rows, 1, 2, None);
    assert_eq!(page.len(), 2);
    assert_eq!(&*page[0].device_name, "srv1");
    assert_eq!(&*page[1].device_name, "srv2");
    assert!(
        sorted_page(&rows, 10, 2, None).is_empty(),
        "offset past end"
    );
}

/// Every `RowSortKey` variant round-trips: each sorts ascending, and reverses
/// under `desc`. Only 3 of the 12 were covered, so a key wired to the wrong
/// field — or one added without a `compare_rows` arm — went unnoticed.
#[test]
fn every_sort_key_orders_and_reverses() {
    // `lo` and `hi` differ in exactly one field, and `lo` must come first when
    // ascending. `device_id` (1 = lo, 2 = hi) is the discriminator, so a key
    // wired to the wrong field is caught by position rather than by re-asking
    // the comparator under test.
    let base = |id: i64| PatchRow {
        device_id: id,
        ..failed_row(1, "dev", "KB1", None)
    };
    macro_rules! case {
        ($key:expr, $field:ident, $lo:expr, $hi:expr) => {{
            let mut l = base(1);
            l.$field = $lo;
            let mut h = base(2);
            h.$field = $hi;
            ($key, l, h)
        }};
    }

    let cases: Vec<(RowSortKey, PatchRow, PatchRow)> = vec![
        case!(
            RowSortKey::Organization,
            organization,
            "alpha".into(),
            "Beta".into()
        ),
        case!(
            RowSortKey::Location,
            location,
            Some("aisle".into()),
            Some("Bay".into())
        ),
        case!(
            RowSortKey::Role,
            device_role,
            Some("app".into()),
            Some("DB".into())
        ),
        case!(
            RowSortKey::Device,
            device_name,
            "alpha".into(),
            "Beta".into()
        ),
        case!(
            RowSortKey::Os,
            os_name,
            Some("alpine".into()),
            Some("Windows".into())
        ),
        case!(RowSortKey::PatchType, patch_type, "OS", "SOFTWARE"),
        case!(RowSortKey::Kb, kb, Some("KB1".into()), Some("KB2".into())),
        case!(RowSortKey::Name, name, "aardvark".into(), "Zebra".into()),
        // Ascending severity is most-urgent-first, so the HIGHER rank is `lo`.
        case!(RowSortKey::Severity, severity_rank, 7, 2),
        // Likewise the larger CVE count; exploited-first is pinned by the group test.
        case!(RowSortKey::Cves, cve_count, Some(9), Some(2)),
        case!(
            RowSortKey::Status,
            status,
            "Approved".into(),
            "Failed".into()
        ),
        case!(
            RowSortKey::FirstSeenDate,
            first_seen_ts,
            Some(100),
            Some(200)
        ),
        case!(
            RowSortKey::InstalledDate,
            installed_ts,
            Some(100),
            Some(200)
        ),
    ];

    assert_eq!(
        cases.len(),
        13,
        "every RowSortKey variant needs a case here"
    );

    for (key, lo, hi) in cases {
        // Fed in reverse so an unsorted passthrough fails.
        let rows = vec![hi, lo];
        let ids = |desc: bool| -> Vec<i64> {
            sorted_page(&rows, 0, 10, Some(RowSort { key, desc }))
                .iter()
                .map(|r| r.device_id)
                .collect()
        };
        assert_eq!(ids(false), vec![1, 2], "{key:?} did not order ascending");
        assert_eq!(ids(true), vec![2, 1], "{key:?} did not reverse under desc");
    }
}

/// `PatchType` and `Status` compare case-sensitively (byte order), unlike the
/// name-ish keys. Both are backend-normalised values, so this pins the current
/// behavior rather than leaving it accidental.
#[test]
fn patch_type_and_status_sort_by_byte_order() {
    let lower = PatchRow {
        patch_type: "os",
        ..failed_row(1, "a", "KB1", None)
    };
    let upper = PatchRow {
        patch_type: "OS",
        ..failed_row(2, "b", "KB1", None)
    };
    let sort = RowSort {
        key: RowSortKey::PatchType,
        desc: false,
    };
    assert_eq!(
        compare_rows(&upper, &lower, sort),
        Ordering::Less,
        "uppercase sorts before lowercase — byte order, not case-insensitive"
    );
}

/// The org-keyed rollups sort a `HashMap`'s output; with a case-insensitive key
/// alone, "Acme" and "ACME" landed in whichever order the map's random seed gave
/// them, so identical runs listed them differently.
#[test]
fn case_only_ties_sort_the_same_way_every_run() {
    let mut a = vec!["acme", "Beta", "ACME", "Acme", "beta"];
    let mut b = vec!["beta", "Acme", "ACME", "Beta", "acme"];
    a.sort_by(|x, y| cmp_ci_total(x, y));
    b.sort_by(|x, y| cmp_ci_total(x, y));
    assert_eq!(a, b);
    assert_eq!(a, ["ACME", "Acme", "acme", "Beta", "beta"]);
}

/// `sort_order` ranks the text columns once instead of comparing strings on every
/// comparison; the order must be exactly the stable comparator's, ties, case
/// folding, missing values and direction included.
#[test]
fn ranked_sort_matches_the_comparator() {
    let words = [
        "acme", "ACME", "Acme", "beta", "Beta", "alpha", "a", "", "Zulu", "zulu",
    ];
    let pick = |i: usize, salt: usize| words[(i * 7 + salt) % words.len()];
    let rows: Vec<PatchRow> = (0..60)
        .map(|i| {
            let opt = |salt: usize| (i % 4 != salt % 4).then(|| pick(i, salt).into());
            PatchRow {
                organization: pick(i, 1).into(),
                device_name: pick(i, 2).into(),
                name: pick(i, 3).into(),
                location: opt(4),
                device_role: opt(5),
                os_name: opt(6),
                kb: opt(7),
                ..failed_row(i as i64, "dev", "KB1", None)
            }
        })
        .collect();
    for key in [
        RowSortKey::Organization,
        RowSortKey::Device,
        RowSortKey::Name,
        RowSortKey::Location,
        RowSortKey::Role,
        RowSortKey::Os,
        RowSortKey::Kb,
    ] {
        for desc in [false, true] {
            let sort = RowSort { key, desc };
            let mut expected: Vec<u32> = (0..rows.len() as u32).collect();
            expected.sort_by(|a, b| compare_rows(&rows[*a as usize], &rows[*b as usize], sort));
            assert_eq!(sort_order(&rows, sort), expected, "{key:?} desc={desc}");
        }
    }
}

#[test]
fn page_rows_sorts_case_insensitively_then_slices() {
    let rows = vec![
        sortable_row("bravo", 5, None),
        sortable_row("Alpha", 5, None),
        sortable_row("charlie", 5, None),
    ];
    let sort = Some(RowSort {
        key: RowSortKey::Device,
        desc: false,
    });
    let names: Vec<_> = sorted_page(&rows, 0, 10, sort)
        .into_iter()
        .map(|r| r.device_name.to_string())
        .collect();
    assert_eq!(names, ["Alpha", "bravo", "charlie"]);
    // The offset/limit slice applies after the sort.
    assert_eq!(&*sorted_page(&rows, 1, 1, sort)[0].device_name, "bravo");
}

#[test]
fn page_rows_desc_reverses_but_missing_values_stay_last() {
    let rows = vec![
        sortable_row("a", 5, Some(100)),
        sortable_row("b", 5, None),
        sortable_row("c", 5, Some(200)),
    ];
    let key = RowSortKey::InstalledDate;
    let names = |desc: bool| -> Vec<String> {
        sorted_page(&rows, 0, 10, Some(RowSort { key, desc }))
            .into_iter()
            .map(|r| r.device_name.to_string())
            .collect()
    };
    assert_eq!(names(false), ["a", "c", "b"]);
    assert_eq!(
        names(true),
        ["c", "a", "b"],
        "None still sorts last on desc"
    );
}

#[test]
fn page_rows_severity_ascending_is_most_urgent_first() {
    let rows = vec![
        sortable_row("low", 2, None),
        sortable_row("crit", 5, None),
        sortable_row("mod", 3, None),
    ];
    let names: Vec<_> = sorted_page(
        &rows,
        0,
        10,
        Some(RowSort {
            key: RowSortKey::Severity,
            desc: false,
        }),
    )
    .into_iter()
    .map(|r| r.device_name.to_string())
    .collect();
    assert_eq!(names, ["crit", "mod", "low"]);
}

fn failed_row(device_id: i64, device: &str, kb: &str, installed_ts: Option<i64>) -> PatchRow {
    PatchRow {
        device_id,
        device_name: device.into(),
        organization: "Contoso".into(),
        location: None,
        device_role: None,
        os_name: None,
        node_class: None,
        needs_reboot: false,
        reboot_expected: crate::model::RebootExpected::None,
        offline: false,
        patch_type: "OS",
        kb: Some(kb.into()),
        name: "Cumulative Update".into(),
        severity: "Critical",
        severity_rank: 5,
        status: "FAILED".into(),
        first_seen_ts: None,
        installed_ts,
        product_identifier: None,
        cve_count: None,
        exploited_cves: None,
    }
}

#[test]
fn build_failures_groups_by_patch_and_counts_distinct_devices() {
    let rows = vec![
        failed_row(1, "srv1", "KB1", Some(100)),
        failed_row(2, "srv2", "KB1", Some(200)), // same patch, second device
        failed_row(1, "srv1", "KB1", Some(50)),  // duplicate device + older
        failed_row(3, "srv3", "KB2", Some(10)),
        // A non-FAILED row in the same set must be ignored.
        PatchRow {
            status: "PENDING".into(),
            ..failed_row(9, "srv9", "KB1", Some(999))
        },
    ];
    let groups = build_failures(&rows);
    assert_eq!(groups.len(), 2, "two distinct failing patches");
    // KB1 fails on 2 distinct devices → sorted ahead of KB2 (1 device).
    let kb1 = &groups[0];
    assert_eq!(kb1.kb.as_deref(), Some("KB1"));
    assert_eq!(kb1.affected_devices, 2, "distinct devices, not records");
    assert_eq!(kb1.latest_failure_ts, Some(200), "most recent failure");
    assert_eq!(kb1.device_names.len(), 2, "full deduped device list");
    assert_eq!(kb1.device_ids, [1, 2], "an id beside every name");
    let capped = kb1.with_names_capped(1);
    assert_eq!((capped.device_names.len(), capped.device_ids), (1, vec![1]));
    assert_eq!(groups[1].affected_devices, 1);
}

#[test]
fn a_capped_list_says_how_many_it_left_out_and_stays_inside_the_cap() {
    let names = ["alpha", "bravo", "charlie", "delta"];
    assert_eq!(
        join_capped(&names, 100),
        "alpha, bravo, charlie, delta",
        "a list that fits is joined whole"
    );
    for cap in [15, 20, 25, 27] {
        let out = join_capped(&names, cap);
        assert!(out.chars().count() <= cap, "{out:?} exceeds {cap}");
        let rest: usize = out
            .rsplit("… and ")
            .next()
            .unwrap()
            .trim_end_matches(" more")
            .parse()
            .unwrap();
        let shown = names.iter().filter(|n| out.contains(*n)).count();
        assert_eq!(shown + rest, names.len(), "{out:?}");
    }
    assert_eq!(clamp_cell("short".into()), "short");
    // Excel counts UTF-16 units: an emoji is two, and a cut cell must still fit.
    let emoji = clamp_cell("😀".repeat(CELL_MAX_CHARS));
    assert!(emoji.encode_utf16().count() <= CELL_MAX_CHARS);
    assert!(emoji.ends_with('…'));
    let long = clamp_cell("é".repeat(CELL_MAX_CHARS + 5));
    assert_eq!(long.chars().count(), CELL_MAX_CHARS);
    assert!(long.ends_with('…'));
}

/// Groups tied on (affected devices, severity) used to come out in `HashMap`
/// order, which differs between processes — so two identical runs listed the same
/// failures differently. Ties now keep first-appearance order.
#[test]
fn tied_failure_groups_keep_first_appearance_order() {
    let kbs: Vec<String> = (0..16).map(|i| format!("KB{i:02}")).collect();
    let rows: Vec<PatchRow> = kbs
        .iter()
        .enumerate()
        .map(|(i, kb)| failed_row(i as i64 + 1, "srv", kb, None))
        .collect();
    let order = |g: &[FailureGroup]| -> Vec<String> {
        g.iter()
            .map(|f| f.kb.as_deref().unwrap_or_default().to_string())
            .collect()
    };
    assert_eq!(order(&build_failures(&rows)), kbs);
    let mut reversed = rows.clone();
    reversed.reverse();
    let mut want = kbs.clone();
    want.reverse();
    assert_eq!(order(&build_failures(&reversed)), want);
}

/// A record with no device id carries the sentinel id, which is not a device: two
/// such failures are not "one affected device", and they add nothing to a patch
/// group's device count or a device group's dispatch target.
#[test]
fn id_less_rows_are_not_counted_or_offered_as_a_device() {
    let rows = vec![
        failed_row(ORPHAN_DEVICE_ID, "(unknown)", "KB1", None),
        failed_row(ORPHAN_DEVICE_ID, "(unknown)", "KB1", None),
        failed_row(4, "srv4", "KB1", None),
    ];
    let failures = build_failures(&rows);
    assert_eq!(failures[0].affected_devices, 1, "only srv4 is a device");
    assert_eq!(failures[0].device_names.len(), 1);

    let by_patch = build_groups(&rows, GroupBy::Patch);
    assert_eq!(by_patch[0].devices, 1);

    let by_device = build_groups(&rows, GroupBy::Device);
    let orphan = by_device
        .iter()
        .find(|g| g.key == ORPHAN_DEVICE_ID.to_string())
        .expect("the id-less bucket is still listed");
    assert_eq!(orphan.device_id, None, "nothing to dispatch against");
    assert_eq!(orphan.devices, 0);
    assert_eq!(orphan.rows, 2);
    let real = by_device.iter().find(|g| g.key == "4").unwrap();
    assert_eq!(real.device_id, Some(4));
    assert_eq!(real.devices, 1);
}

/// The build_rows side of the same sentinel: a record with no `deviceId` lands on
/// [`ORPHAN_DEVICE_ID`], which no NinjaOne device can have.
#[test]
fn a_record_with_no_device_id_gets_the_orphan_sentinel() {
    let mut p = patch(1, "MANUAL", "CRITICAL", Some(1));
    p.device_id = None;
    let patches = [p];
    let refs = refs(&patches);
    let rows = build_rows(
        &HashMap::new(),
        &maps(),
        &[PatchSource {
            records: &refs,
            type_label: "OS",
            status_override: None,
            status_filter: None,
        }],
        &FilterParams::default().prepare(),
    );
    assert_eq!(rows.len(), 1, "an unscoped query keeps orphans");
    assert_eq!(rows[0].device_id, ORPHAN_DEVICE_ID);
}

fn scope_filter() -> FilterParams {
    FilterParams {
        organization_ids: Vec::new(),
        location_ids: Vec::new(),
        role_ids: Vec::new(),
        device_group_ids: Vec::new(),
        node_classes: Vec::new(),
        os_name_contains: None,
        search: None,
        severities: Vec::new(),
        detected_within_days: None,
        detected_after: None,
        detected_before: None,
        installed_after: None,
        installed_before: None,
        exploited_only: false,
    }
}

const BOTH_FAMILIES: PatchFamilies = PatchFamilies {
    os: true,
    software: true,
};

fn facet<'a>(scope: &'a QueryScope, label: &str) -> Option<&'a str> {
    scope
        .facets
        .iter()
        .chain(&scope.patch_facets)
        .find(|(l, _)| *l == label)
        .map(|(_, v)| v.as_str())
}

fn labels(list: &[(&'static str, String)]) -> Vec<&'static str> {
    list.iter().map(|(l, _)| *l).collect()
}

/// An unfiltered export must *say* it is unfiltered. On a printed artifact the
/// absence of narrowing lines is indistinguishable from a renderer that dropped
/// them, and the two readings differ by the whole fleet.
#[test]
fn an_unnarrowed_query_states_that_it_covers_the_whole_fleet() {
    let scope = build_query_scope(
        &scope_filter(),
        &maps(),
        BOTH_FAMILIES,
        &[PatchStatus::Pending],
        None,
    );
    assert_eq!(
        facet(&scope, "Scope"),
        Some("Whole fleet \u{2014} no device or patch filters applied")
    );
    // The two facets that always apply are still stated.
    assert_eq!(
        facet(&scope, "Patch type"),
        Some("OS and third-party patches")
    );
    assert_eq!(facet(&scope, "Status"), Some("Pending"));
    assert_eq!(
        facet(&scope, "Install history since"),
        None,
        "a Pending-only query never reached the history endpoints"
    );
}

/// The whole-fleet line sits in the every-sheet tier, so only a device facet may
/// remove it. A severity- or search-only query used to drop it, leaving the
/// compliance sheet of a CRITICAL-only export with no statement of its population.
/// And a blank needle is no facet at all.
#[test]
fn patch_facets_and_blank_needles_keep_the_whole_fleet_line() {
    let mut filter = scope_filter();
    filter.severities = vec!["CRITICAL".into()];
    filter.search = Some("KB5040434".into());
    filter.detected_after = Some(1_777_000_000);
    let scope = build_query_scope(
        &filter,
        &maps(),
        BOTH_FAMILIES,
        &[PatchStatus::Pending],
        None,
    );
    assert_eq!(
        facet(&scope, "Scope"),
        Some("Whole fleet \u{2014} no device filters applied")
    );
    assert!(!scope.device_scoped);
    assert_eq!(facet(&scope, "Severity"), Some("CRITICAL"));

    let mut blank = scope_filter();
    blank.os_name_contains = Some("   ".into());
    blank.search = Some(" \t".into());
    blank.node_classes = vec![" ".into()];
    let scope = build_query_scope(
        &blank,
        &maps(),
        BOTH_FAMILIES,
        &[PatchStatus::Pending],
        None,
    );
    assert_eq!(
        facet(&scope, "Scope"),
        Some("Whole fleet \u{2014} no device or patch filters applied")
    );
    assert_eq!(facet(&scope, "OS name contains"), None);
    assert_eq!(facet(&scope, "OS type"), None);
    assert_eq!(facet(&scope, "Search"), None);
    assert!(!scope.device_scoped);
    assert_eq!(
        scope.fingerprint,
        build_query_scope(
            &scope_filter(),
            &maps(),
            BOTH_FAMILIES,
            &[PatchStatus::Pending],
            None
        )
        .fingerprint,
        "a blank needle measures the same thing as no needle"
    );

    let mut os = scope_filter();
    os.os_name_contains = Some(" Server ".into());
    let scope = build_query_scope(&os, &maps(), BOTH_FAMILIES, &[PatchStatus::Pending], None);
    assert!(scope.device_scoped);
    assert_eq!(facet(&scope, "Scope"), None);
    assert_eq!(facet(&scope, "OS name contains"), Some("Server"));
}

/// Two different scopes must not fingerprint alike, and one scope must fingerprint
/// alike however it was spelled — and on every run of a relative window.
#[test]
fn the_scope_fingerprint_separates_scopes_and_ignores_spelling() {
    let fp = |f: &FilterParams, statuses: &[PatchStatus]| {
        build_query_scope(f, &maps(), BOTH_FAMILIES, statuses, None).fingerprint
    };
    let pending = [PatchStatus::Pending];
    let mut org_a = scope_filter();
    org_a.organization_ids = vec![10];
    let mut org_b = scope_filter();
    org_b.organization_ids = vec![77];
    assert_ne!(fp(&org_a, &pending), fp(&org_b, &pending));
    assert_ne!(fp(&org_a, &pending), fp(&scope_filter(), &pending));

    let mut sev = scope_filter();
    sev.severities = vec!["CRITICAL".into()];
    assert_ne!(
        fp(&sev, &pending),
        fp(&scope_filter(), &pending),
        "a severity-only run counts different detail rows"
    );
    assert_ne!(
        fp(&scope_filter(), &pending),
        fp(&scope_filter(), &[PatchStatus::Failed])
    );

    let mut exploited = scope_filter();
    exploited.exploited_only = true;
    assert_ne!(
        fp(&exploited, &pending),
        fp(&scope_filter(), &pending),
        "an exploited-only run lists fewer rows without the rest being resolved"
    );
    assert!(
        !fp(&scope_filter(), &pending).contains("exploited"),
        "fingerprints recorded before the facet existed still match"
    );
    let scope = build_query_scope(&exploited, &maps(), BOTH_FAMILIES, &pending, None);
    assert!(facet(&scope, "Known exploited only").is_some(), "{scope:?}");
    assert_eq!(
        facet(&scope, "Scope"),
        Some("Whole fleet \u{2014} no device filters applied"),
        "a patch facet, so the device tier is still whole-fleet"
    );

    let mut upper = scope_filter();
    upper.os_name_contains = Some("SERVER".into());
    upper.severities = vec!["CRITICAL".into(), "IMPORTANT".into()];
    let mut lower = scope_filter();
    lower.os_name_contains = Some(" server".into());
    lower.severities = vec!["important".into(), "critical".into()];
    assert_eq!(fp(&upper, &pending), fp(&lower, &pending));

    let mut monday = scope_filter();
    monday.detected_within_days = Some(30);
    monday.detected_after = Some(1_777_000_000);
    let mut tuesday = monday.clone();
    tuesday.detected_after = Some(1_777_086_400);
    assert_eq!(
        fp(&monday, &pending),
        fp(&tuesday, &pending),
        "a relative window is the same question on every run"
    );
}

/// Ids resolve to the names the operator picked them by, and an id the lookups
/// can't resolve prints as `id N` — two unresolved ids rendering as
/// "(unknown), (unknown)" would say neither how many were selected nor which.
#[test]
fn the_scope_block_names_every_active_facet() {
    let mut filter = scope_filter();
    filter.organization_ids = vec![10, 77];
    filter.location_ids = vec![100];
    filter.role_ids = vec![2];
    filter.device_group_ids = vec![7, 8];
    filter.node_classes = vec!["WINDOWS_SERVER".into()];
    filter.os_name_contains = Some("Server 2019".into());
    filter.severities = vec!["CRITICAL".into(), "IMPORTANT".into()];
    filter.search = Some("KB5040434".into());
    filter.detected_within_days = Some(30);
    filter.detected_after = Some(1_777_000_000);
    filter.detected_before = Some(1_779_000_000);

    let scope = build_query_scope(
        &filter,
        &maps(),
        PatchFamilies {
            os: true,
            software: false,
        },
        &[PatchStatus::Pending, PatchStatus::Failed],
        Some(InstallWindow {
            after: 1_776_000_000,
            before: None,
            relative_days: Some(30),
        }),
    );

    assert_eq!(facet(&scope, "Scope"), None, "something was narrowed");
    assert_eq!(facet(&scope, "Organizations"), Some("Contoso, id 77"));
    assert_eq!(facet(&scope, "Locations"), Some("HQ"));
    assert_eq!(facet(&scope, "Device roles"), Some("Domain Controller"));
    assert_eq!(facet(&scope, "Device groups"), Some("id 8, Patch ring 1"));
    assert_eq!(facet(&scope, "OS type"), Some("WINDOWS_SERVER"));
    assert_eq!(facet(&scope, "OS name contains"), Some("Server 2019"));
    assert_eq!(facet(&scope, "Patch type"), Some("OS patches only"));
    assert_eq!(facet(&scope, "Status"), Some("Pending, Failed"));
    assert_eq!(facet(&scope, "Severity"), Some("CRITICAL, IMPORTANT"));
    assert_eq!(facet(&scope, "Search"), Some("KB5040434"));
    // Absolute, so it still means the same thing when the report is read months
    // later; the relative window the operator picked rides along in parentheses.
    assert_eq!(
        facet(&scope, "First seen after"),
        Some("2026-04-24 03:06 UTC (last 30 days)")
    );
    assert_eq!(
        facet(&scope, "First seen before"),
        Some("2026-05-17 06:40 UTC")
    );
    // The relative lookback reads like the first-seen window: absolute bound,
    // with the control the operator used in parentheses.
    assert_eq!(
        facet(&scope, "Install history since"),
        Some("2026-04-12 13:20 UTC (last 30 days)")
    );
    assert_eq!(
        facet(&scope, "Install history until"),
        None,
        "a relative lookback runs up to the query time"
    );

    // The two tiers, so the exports can say which facets reach the fleet sheets.
    // `Patch type` is fleet-wide: only the families fetched are in the rollups.
    assert_eq!(
        labels(&scope.facets),
        vec![
            "Organizations",
            "Locations",
            "Device roles",
            "Device groups",
            "OS type",
            "OS name contains",
            "Patch type",
        ]
    );
    assert_eq!(
        labels(&scope.patch_facets),
        vec![
            "Status",
            "Severity",
            "Search",
            "First seen after",
            "First seen before",
            "Install history since",
        ]
    );
}

/// A custom install range is printed as the two absolute bounds it ran under, with
/// no "(last N days)" tail, and — unlike the relative lookback, which moves every
/// run — it is a different question, so it separates the fingerprint too.
#[test]
fn an_absolute_install_range_prints_both_bounds_and_keys_the_fingerprint() {
    let filter = scope_filter();
    let range = InstallWindow {
        after: 1_776_000_000,
        before: Some(1_777_000_000),
        relative_days: None,
    };
    let scope = build_query_scope(
        &filter,
        &maps(),
        BOTH_FAMILIES,
        &[PatchStatus::Installed],
        Some(range),
    );
    assert_eq!(
        facet(&scope, "Install history since"),
        Some("2026-04-12 13:20 UTC")
    );
    assert_eq!(
        facet(&scope, "Install history until"),
        Some("2026-04-24 03:06 UTC")
    );
    // Both in the patch tier: the install history narrows only the detail rows.
    assert!(labels(&scope.patch_facets).contains(&"Install history until"));
    assert!(!labels(&scope.facets).contains(&"Install history until"));

    let key = |w: Option<InstallWindow>| {
        build_query_scope(
            &filter,
            &maps(),
            BOTH_FAMILIES,
            &[PatchStatus::Installed],
            w,
        )
        .fingerprint
    };
    let relative = |days| InstallWindow {
        after: 1_776_000_000 - days,
        before: None,
        relative_days: Some(days),
    };
    assert_eq!(
        key(None),
        key(Some(relative(30))),
        "the relative lookback was never part of the key, so old history still matches"
    );
    assert_ne!(key(None), key(Some(range)));
    assert_ne!(
        key(Some(range)),
        key(Some(InstallWindow {
            before: None,
            ..range
        }))
    );
}

/// A window entered as an absolute date carries no "(last N days)" tail — that
/// parenthetical describes the control the operator used, not the bound.
#[test]
fn an_absolute_first_seen_bound_is_not_labelled_as_a_relative_window() {
    let mut filter = scope_filter();
    filter.detected_after = Some(1_777_000_000);
    let scope = build_query_scope(
        &filter,
        &maps(),
        BOTH_FAMILIES,
        &[PatchStatus::Pending],
        None,
    );
    assert_eq!(
        facet(&scope, "First seen after"),
        Some("2026-04-24 03:06 UTC")
    );
}

/// Every fleet-health rollup describes one population. The HTML report prints
/// the compliance sections and these two charts in sequence under a header
/// stating "Compliance covers online devices only (N offline devices excluded)",
/// so a rollup that counts a wider set makes that sentence false for part of its
/// own document — and the gap is exactly the excluded backlog, which is the one
/// thing a reader cannot recover from the numbers on the page.
#[test]
fn severity_and_age_rollups_cover_the_same_devices_compliance_does() {
    let online = device(1, 10, "Windows Server 2022");
    let mut offline = device(2, 10, "Windows Server 2022");
    offline.offline = Some(true);
    let devices = [online, offline];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let maps = maps();

    // One pending Critical on the online device; three on the offline one, plus
    // an orphan with no device in inventory at all.
    let mut orphan = patch(1, "MANUAL", "CRITICAL", Some(5));
    orphan.device_id = Some(999);
    let current = vec![
        patch(1, "MANUAL", "CRITICAL", Some(5)),
        patch(2, "MANUAL", "CRITICAL", Some(5)),
        patch(2, "MANUAL", "CRITICAL", Some(5)),
        patch(2, "MANUAL", "CRITICAL", Some(5)),
        orphan,
    ];
    let current = refs(&current);

    let summaries = summaries_for(
        &devices.iter().collect::<Vec<_>>(),
        &current,
        &sla30(),
        &maps,
    );
    let compliance = build_compliance(&summaries, &current, &by_id, &maps, &sla30());
    let severity = build_severity_by_org(&current, &by_id, &maps);
    let age = build_age_buckets(&current, &by_id, Timestamp::now());

    assert_eq!(
        compliance.len(),
        1,
        "one organization, not an (unknown) too"
    );
    assert_eq!(
        compliance[0].devices_total, 1,
        "the offline device is excluded"
    );
    assert_eq!(compliance[0].urgent_pending, 1, "and so is its backlog");

    let severity_total: usize = severity.iter().map(|o| o.counts.total()).sum();
    assert_eq!(
        severity_total, compliance[0].urgent_pending,
        "the severity breakdown counted the devices compliance excluded"
    );
    assert_eq!(
        severity.len(),
        1,
        "an orphan patch must not open its own (unknown) organization here \
         when compliance drops it"
    );
    let age_total: usize = age.iter().map(|b| b.count).sum();
    assert_eq!(
        age_total, compliance[0].urgent_pending,
        "the age histogram counted them too"
    );
    // The worst-devices list is over the same population; the offline device's
    // backlog is listed separately rather than silently dropped.
    let (worst, offline_list) = build_device_backlogs(&current, &by_id, &maps, &sla30());
    let worst_total: usize = worst.devices.iter().map(|d| d.pending_total).sum();
    assert_eq!(
        worst_total, compliance[0].urgent_pending,
        "the worst-devices list counted the devices compliance excluded"
    );
    assert_eq!(offline_list.devices.len(), 1);
    assert_eq!(offline_list.devices[0].pending_total, 3);
}

/// The approval split reads the **vendor** status on the cached record. `MANUAL`
/// is awaiting approval, `APPROVED` is approved-not-installed, and an untyped or
/// FAILED record is pending (it still breaks compliance) but in neither column —
/// the `status_override = MANUAL` that labels an untyped row PENDING is a display
/// decision and never reaches the rollups. Both columns count every severity,
/// unlike the urgent SLA columns beside them.
#[test]
fn the_approval_split_uses_the_vendor_status_across_every_severity() {
    let d1 = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d1)]);
    let maps = maps();
    let mut untyped = patch(1, "MANUAL", "CRITICAL", Some(5));
    untyped.status = None;
    let current = vec![
        patch(1, "MANUAL", "CRITICAL", Some(5)),
        patch(1, "MANUAL", "LOW", Some(5)),
        patch(1, "APPROVED", "OPTIONAL", Some(5)),
        patch(1, "FAILED", "CRITICAL", Some(5)),
        patch(1, "REJECTED", "CRITICAL", Some(5)),
        untyped,
    ];
    let current = refs(&current);
    let summaries = summaries_for(&[&d1], &current, &sla30(), &maps);

    let org = &build_compliance(&summaries, &current, &by_id, &maps, &sla30())[0];
    assert_eq!(org.awaiting_approval, 2, "MANUAL of any severity");
    assert_eq!(org.approved_not_installed, 1, "APPROVED of any severity");
    assert_eq!(
        summaries[0].pending_count, 5,
        "FAILED and untyped are still pending — just not in either approval column"
    );
    let os = &build_compliance_by_os(&summaries, &current, &by_id, &sla30())[0];
    assert_eq!(
        (os.awaiting_approval, os.approved_not_installed),
        (2, 1),
        "the by-OS rollup shares the accumulator"
    );
}

/// Stuck = APPROVED and first seen past the threshold (undated counts, as in the
/// SLA-aged column). Grouped per device, oldest first, over the same population
/// as compliance — so the fleet totals equal the compliance columns' sums, and an
/// offline device's approvals appear in neither.
#[test]
fn stuck_approvals_group_per_device_oldest_first_over_the_rollup_population() {
    let d1 = device(1, 10, "Windows Server 2022");
    let d2 = device(2, 10, "Windows Server 2022");
    let d3 = device(3, 10, "Windows Server 2022");
    let mut offline = device(4, 10, "Windows Server 2022");
    offline.offline = Some(true);
    let devices = [d1, d2, d3, offline];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let maps = maps();
    let mut undated = patch(3, "APPROVED", "LOW", None);
    undated.collected_timestamp = None;
    let current = vec![
        patch(1, "APPROVED", "CRITICAL", Some(40)),
        patch(1, "APPROVED", "LOW", Some(90)),
        patch(1, "APPROVED", "LOW", Some(2)), // approved, but recent: not stuck
        patch(2, "APPROVED", "CRITICAL", Some(200)),
        undated,
        patch(2, "MANUAL", "CRITICAL", Some(300)), // awaiting a person, not stuck
        patch(4, "APPROVED", "CRITICAL", Some(400)), // offline: outside the population
    ];
    let current = refs(&current);
    let now = Timestamp::now();
    let backlog = build_approval_backlog(&current, &by_id, &maps, 30, now);

    assert_eq!(backlog.stuck_after_days, 30);
    assert_eq!(backlog.approved_not_installed, 5);
    assert_eq!(backlog.awaiting_approval, 1);
    assert_eq!(backlog.stuck_patches, 4);
    assert_eq!(backlog.stuck_devices_total, 3);
    let order: Vec<(i64, usize)> = backlog
        .stuck_devices
        .iter()
        .map(|d| (d.device_id, d.patches))
        .collect();
    assert_eq!(
        order,
        vec![(2, 1), (1, 2), (3, 1)],
        "oldest first seen first, the undated device last"
    );
    assert_eq!(&backlog.stuck_devices[1].organization, "Contoso");
    assert_eq!(
        backlog.stuck_devices[1].oldest_first_seen_ts,
        Some((now - crate::model::days(90)).as_second()),
        "the device's oldest stuck patch, not its newest"
    );
    assert_eq!(backlog.stuck_devices[2].oldest_first_seen, None);

    // The fleet totals are the compliance columns summed: one population.
    let summaries = summaries_for(
        &devices.iter().collect::<Vec<_>>(),
        &current,
        &sla30(),
        &maps,
    );
    let compliance = build_compliance(
        &summaries,
        &current,
        &by_id,
        &maps,
        &SlaCutoffs::new(&SlaPolicy::default(), now),
    );
    let sum = |f: fn(&ComplianceBucket) -> usize| compliance.iter().map(f).sum::<usize>();
    assert_eq!(sum(|b| b.awaiting_approval), backlog.awaiting_approval);
    assert_eq!(
        sum(|b| b.approved_not_installed),
        backlog.approved_not_installed
    );

    // The summary copy is capped, and keeps every total.
    let capped = backlog.capped(1);
    assert_eq!(capped.stuck_devices.len(), 1);
    assert_eq!(capped.stuck_devices_total, 3);
    assert_eq!(capped.stuck_patches, 4);
}

#[test]
fn build_severity_by_org_buckets_pending_patches() {
    let d1 = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d1)]);
    let maps = maps();
    let current = vec![
        patch(1, "MANUAL", "CRITICAL", Some(1)),
        patch(1, "APPROVED", "IMPORTANT", Some(1)),
        patch(1, "REJECTED", "CRITICAL", Some(1)), // not pending → ignored
    ];
    let sev = build_severity_by_org(&refs(&current), &by_id, &maps);
    assert_eq!(sev.len(), 1);
    assert_eq!(&*sev[0].organization, "Contoso");
    assert_eq!(sev[0].counts.critical, 1);
    assert_eq!(sev[0].counts.important, 1);
    assert_eq!(sev[0].counts.moderate, 0);
}

#[test]
fn build_age_buckets_separate_undated_patches_from_genuinely_old_ones() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let mut undated = patch(1, "MANUAL", "CRITICAL", Some(5));
    undated.collected_timestamp = None;
    let current = vec![
        patch(1, "MANUAL", "CRITICAL", Some(5)),   // 0-30
        patch(1, "MANUAL", "CRITICAL", Some(200)), // 181+
        undated,
        patch(1, "INSTALLED", "CRITICAL", Some(5)), // not pending → ignored
    ];
    let buckets = build_age_buckets(&refs(&current), &by_id, Timestamp::now());
    assert_eq!(buckets.len(), 6, "five age bands plus the undated bucket");
    assert_eq!(buckets[0].count, 1, "0-30 bucket");
    // The undated patch must NOT inflate 181+: folding it in made the tallest,
    // most alarming bar mean "we have no timestamp" rather than "this is old".
    assert_eq!(
        buckets[4].count, 1,
        "181+ holds only the genuinely aged one"
    );
    assert_eq!(&*buckets[5].label, "Unknown");
    assert_eq!(buckets[5].count, 1, "the undated patch lands in Unknown");
}

/// Each label claims exactly the days its arm matches: 180 days is "91-180", and
/// the open-ended bucket starts past 180. The labels once read "91-180" / "180+",
/// assigning day 180 to both. A bound is compared on the exact age, as the SLA is:
/// 30.5 days old used to floor into "0-30 days" while a 30-day SLA counted it past.
#[test]
fn age_bucket_labels_match_their_boundaries() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    // Whole seconds, so a record stamped exactly N days back is exactly N days old.
    let now = Timestamp::from_second(Timestamp::now().as_second()).unwrap();
    let aged_secs = |secs: i64| {
        let mut p = patch(1, "MANUAL", "CRITICAL", None);
        p.collected_timestamp = Some((now - SignedDuration::from_secs(secs)).as_second() as f64);
        p
    };
    let aged = |days: i64| aged_secs(days * 86_400);
    let sla = SlaCutoffs::new(
        &SlaPolicy {
            exempt: SlaExempt::NONE,
            ..SlaPolicy::default()
        },
        now,
    );
    for (secs, label, past_sla) in [
        (30 * 86_400, "0-30 days", false),
        (30 * 86_400 + 43_200, "31-60 days", true),
    ] {
        let current = [aged_secs(secs)];
        let buckets = build_age_buckets(&refs(&current), &by_id, now);
        let hit: Vec<&str> = buckets
            .iter()
            .filter(|b| b.count > 0)
            .map(|b| b.label.as_str())
            .collect();
        assert_eq!(hit, [label], "a patch first seen {secs}s ago");
        assert_eq!(sla.is_aged(&refs(&current)[0]), past_sla, "{secs}s");
    }
    for (days, label) in [
        (30, "0-30 days"),
        (31, "31-60 days"),
        (60, "31-60 days"),
        (61, "61-90 days"),
        (90, "61-90 days"),
        (91, "91-180 days"),
        (180, "91-180 days"),
        (181, "181+ days"),
    ] {
        let current = [aged(days)];
        let buckets = build_age_buckets(&refs(&current), &by_id, now);
        let hit: Vec<&str> = buckets
            .iter()
            .filter(|b| b.count > 0)
            .map(|b| b.label.as_str())
            .collect();
        assert_eq!(hit, [label], "a patch first seen {days} days ago");
    }
}

/// Path of the fixture this module generates, relative to the repo root.
const DEMO_MIRROR_FIXTURE: &str = "../web-rs/tests/backend-grouping.json";

/// Emits the grouping fixture `web-rs` asserts its demo implementation against, and
/// fails when the committed copy is out of date.
///
/// `web-rs/src/demo.rs` re-implements `group_key`, `build_groups` and
/// `group_members` by hand, because the browser demo has no backend to ask. Its own
/// tests assert *properties* — that device groups lead with the worst severity, that
/// patch groups partition the rows — and properties are exactly what a divergence
/// can satisfy while still being wrong. Commit cc33b0a is the receipt: demo group
/// headers hardcoded `offline: false` / `needsReboot: false`, and demo search was a
/// substring match where the backend strips a `KB` prefix on both sides. Every
/// property test still passed.
///
/// So the backend emits its real output for a shared input, and the frontend asserts
/// byte-equality against it. Neither side can drift without a red test, and the
/// generator is the backend itself rather than a hand-written expectation.
///
/// Regenerate deliberately with `just fixtures`. A diff here means the frontend
/// must change too.
#[test]
fn demo_grouping_fixture_is_current() {
    // Deliberately exercises the fields cc33b0a found wrong: a group spanning an
    // offline device, one needing a reboot, mixed families, and a KB-prefixed name.
    // Severity label and rank must agree on every row. The backend groups on the
    // numeric rank; the frontend mirror drops that field and re-derives it from the
    // label, so a fixture that varies one without the other tests nothing and fails
    // for the wrong reason. Real rows always carry both from the same enum.
    let sev = |rank: u8| -> (&'static str, u8) {
        match rank {
            7 => ("Critical", 7),
            5 => ("Security", 5),
            3 => ("Recommended", 3),
            _ => ("Low", 2),
        }
    };
    //
    // The product rows exercise `GroupBy::Product`: one product across three
    // titles, two of which strip to the same name and outvote the third; a
    // single-version product; and a software record with no identifier, which
    // must fall back to the by-patch key.
    let mut rows = vec![
        group_row(1, "web-01", Some("KB5040434"), "Cumulative Update", 7),
        product_row(1, "web-01", "Google Chrome 138", Some("chrome-uuid"), 3),
        group_row(2, "web-02", Some("KB5040434"), "Cumulative Update", 7),
        group_row(3, "db-01", Some("KB5031234"), "Security Update", 5),
        product_row(3, "db-01", "7-Zip 24.09", Some("7zip-uuid"), 2),
        product_row(
            2,
            "web-02",
            "Google Chrome 138.0.7204.50",
            Some("chrome-uuid"),
            3,
        ),
        product_row(
            3,
            "db-01",
            "Google Chrome 137.0.7151.69",
            Some("chrome-uuid"),
            3,
        ),
        product_row(2, "web-02", "Legacy Tool 1.0", None, 2),
    ];
    for row in &mut rows {
        let (label, rank) = sev(row.severity_rank);
        row.severity = label;
        row.severity_rank = rank;
    }
    // Exercise the exact fields cc33b0a found the demo hardcoding.
    rows[1].offline = true;
    rows[2].needs_reboot = true;
    rows[3].offline = true;
    // A group's estimate is any member's: the KB5040434 group spans this row and
    // web-02's, which carries none.
    rows[0].reboot_expected = crate::model::RebootExpected::Likely;
    // The vendor's own answers, so the demo's group fold is held to each branch.
    rows[3].reboot_expected = crate::model::RebootExpected::No;
    rows[4].reboot_expected = crate::model::RebootExpected::Maybe;
    rows[5].reboot_expected = crate::model::RebootExpected::Yes;
    // And an exploited one, so the demo's exploited-first order is held to this one.
    rows[0].cve_count = Some(2);
    rows[0].exploited_cves = Some("CVE-2026-21002".into());

    let fixture = serde_json::json!({
        "_comment": "Generated by rows::tests::demo_grouping_fixture_is_current. \
                     Do not edit by hand — see that test for why this exists.",
        "rows": rows,
        "byDevice": build_groups(&rows, GroupBy::Device),
        "byPatch": build_groups(&rows, GroupBy::Patch),
        "byProduct": build_groups(&rows, GroupBy::Product),
        "keysByDevice": rows.iter().map(|r| group_key(r, GroupBy::Device)).collect::<Vec<_>>(),
        "keysByPatch": rows.iter().map(|r| group_key(r, GroupBy::Patch)).collect::<Vec<_>>(),
        "keysByProduct": rows.iter().map(|r| group_key(r, GroupBy::Product)).collect::<Vec<_>>(),
    });
    crate::fixtures::assert_fixture_current(DEMO_MIRROR_FIXTURE, &fixture);
}
// --- Per-severity SLA ---------------------------------------------------------

fn policy(default_days: i64, by_severity: SlaBySeverity) -> SlaPolicy {
    SlaPolicy {
        default_days,
        by_severity,
        exempt: SlaExempt::NONE,
    }
}

/// Each patch ages against its own band's window; a band without an override, and
/// `Unknown` always, take the default.
#[test]
fn each_patch_ages_against_its_own_bands_cutoff() {
    let sla = SlaCutoffs::new(
        &policy(
            30,
            SlaBySeverity {
                critical: Some(7),
                important: Some(60),
                ..SlaBySeverity::default()
            },
        ),
        Timestamp::now(),
    );
    let aged = |sev: &str, days: i64| {
        sla.is_aged(&PatchRecord::vendor(&patch(1, "MANUAL", sev, Some(days))))
    };
    assert!(aged("CRITICAL", 10), "past the 7-day Critical window");
    assert!(!aged("CRITICAL", 5));
    assert!(!aged("IMPORTANT", 45), "inside the 60-day Important window");
    assert!(aged("IMPORTANT", 61));
    assert!(aged("MODERATE", 45), "no override: the 30-day default");
    assert!(!aged("MODERATE", 10));
    assert!(
        aged("something-new", 45),
        "unmapped → Unknown → the default"
    );
    assert!(!aged("something-new", 10));
    assert!(
        sla.is_aged(&PatchRecord::vendor(&patch(1, "MANUAL", "LOW", None))),
        "undated still can't be proven recent"
    );
}

/// A band held to No SLA is never past SLA — not when it is old, and not when it is
/// undated — while every other band keeps its window.
#[test]
fn a_no_sla_band_is_never_past_sla() {
    let sla = SlaCutoffs::new(
        &SlaPolicy {
            exempt: SlaExempt {
                optional: true,
                ..SlaExempt::NONE
            },
            ..policy(30, SlaBySeverity::default())
        },
        Timestamp::now(),
    );
    let aged = |sev: &str, days: Option<i64>| {
        sla.is_aged(&PatchRecord::vendor(&patch(1, "MANUAL", sev, days)))
    };
    assert!(!aged("OPTIONAL", Some(400)));
    assert!(!aged("NONE", Some(400)), "NONE is Optional");
    assert!(
        !aged("OPTIONAL", None),
        "undated, but there is no target to miss"
    );
    assert!(aged("LOW", Some(45)), "Low keeps the default window");
    assert!(aged("something-new", None), "Unknown has no switch");
}

/// Security is urgent — NinjaOne's engine vocabulary grades its monthly security
/// updates `security`, with no `important` — while Moderate and Recommended are
/// not, and an urgent record past its window is Urgent Past SLA.
#[test]
fn security_patches_are_urgent_and_moderate_ones_are_not() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let maps = maps();
    let current = vec![
        patch(1, "MANUAL", "security", Some(45)),
        patch(1, "MANUAL", "CRITICAL", Some(5)),
        patch(1, "MANUAL", "MODERATE", Some(45)),
        patch(1, "MANUAL", "recommended", Some(45)),
    ];
    let summaries = summaries_for(&[&d], &refs(&current), &sla30(), &maps);
    let org = &build_compliance(&summaries, &refs(&current), &by_id, &maps, &sla30())[0];
    assert_eq!(org.urgent_pending, 2, "the Security and the Critical");
    assert_eq!(org.urgent_past_sla, 1, "only the 45-day-old Security");
    assert_eq!(summaries[0].urgent_past_sla, 1);
}

/// Within SLA is "no pending record past its own band's window": a device whose
/// only backlog is recent, or held to No SLA, is Within SLA but not Fully patched;
/// one past SLA in any band is neither. It reconciles with the worst-devices list,
/// which ranks by the same per-device past-SLA count.
#[test]
fn within_sla_counts_devices_with_nothing_past_its_window() {
    let devices = [
        device(1, 10, "Windows Server 2022"), // recent Critical only
        device(2, 10, "Windows Server 2022"), // old Optional, held to No SLA
        device(3, 10, "Windows Server 2022"), // old Moderate: past SLA
        device(4, 10, "Windows Server 2022"), // clean
    ];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let maps = maps();
    let current = vec![
        patch(1, "MANUAL", "CRITICAL", Some(3)),
        patch(2, "MANUAL", "OPTIONAL", Some(200)),
        patch(3, "MANUAL", "MODERATE", Some(45)),
    ];
    let sla = SlaCutoffs::new(&SlaPolicy::default(), Timestamp::now()); // Optional: No SLA
    let refs = refs(&current);
    let summaries = summaries_for(&devices.iter().collect::<Vec<_>>(), &refs, &sla, &maps);
    let org = &build_compliance(&summaries, &refs, &by_id, &maps, &sla)[0];
    assert_eq!(org.devices_total, 4);
    assert_eq!(org.devices_within_sla, 3, "devices 1, 2 and 4");
    assert_eq!(org.devices_fully_patched, 1, "device 4 only");
    assert!((org.within_sla_pct - 75.0).abs() < 1e-9);
    assert!((org.fully_patched_pct - 25.0).abs() < 1e-9);
    assert!(org.devices_fully_patched <= org.devices_within_sla);

    let (worst, _) = build_device_backlogs(&refs, &by_id, &maps, &sla);
    let past: Vec<i64> = worst
        .devices
        .iter()
        .filter(|d| d.past_sla > 0)
        .map(|d| d.device_id)
        .collect();
    assert_eq!(
        past,
        [3],
        "the worst list's Past SLA marks exactly the device out of SLA"
    );
    for s in &summaries {
        let listed = worst.devices.iter().find(|d| d.device_id == s.device_id);
        assert_eq!(
            listed.map_or(0, |d| d.past_sla),
            s.past_sla,
            "{}",
            s.device_name
        );
    }
}

/// The fleet total is device-weighted: summed counts, recomputed percentages —
/// never the mean of the organization rows.
#[test]
fn the_fleet_total_is_device_weighted() {
    let bucket = |org: &str, total, within, full| ComplianceBucket {
        organization: org.into(),
        devices_total: total,
        devices_within_sla: within,
        within_sla_pct: within as f64 * 100.0 / total as f64,
        devices_fully_patched: full,
        fully_patched_pct: full as f64 * 100.0 / total as f64,
        urgent_pending: 1,
        urgent_past_sla: 1,
        awaiting_approval: 1,
        approved_not_installed: 1,
    };
    let total = ComplianceBucket::total(&[bucket("A", 2, 1, 0), bucket("B", 198, 198, 99)]);
    assert_eq!(total.organization, "All organizations");
    assert_eq!(total.devices_total, 200);
    assert_eq!(total.devices_within_sla, 199);
    assert!(
        (total.within_sla_pct - 99.5).abs() < 1e-9,
        "not the 75% mean of 50 and 100"
    );
    assert!((total.fully_patched_pct - 49.5).abs() < 1e-9);
    assert_eq!(
        (
            total.urgent_pending,
            total.urgent_past_sla,
            total.awaiting_approval
        ),
        (2, 2, 2)
    );
    assert_eq!(ComplianceBucket::total(&[]).devices_total, 0);
}

/// An organization whose devices are all offline or non-patchable has no row; it is
/// named instead, and an organization with any counted device is not.
#[test]
fn organizations_with_no_counted_device_are_named() {
    let mut offline = device(1, 10, "Windows Server 2022");
    offline.offline = Some(true);
    let mut switch = device(2, 20, "Cisco IOS");
    switch.node_class = Some("NMS_SWITCH".into());
    let mixed_offline = {
        let mut d = device(3, 30, "Windows Server 2022");
        d.offline = Some(true);
        d
    };
    let mixed_online = device(4, 30, "Windows Server 2022");
    let maps = LookupMaps {
        orgs: HashMap::from([
            (10, "Contoso".to_string()),
            (20, "adatum".to_string()),
            (30, "Fabrikam".to_string()),
        ]),
        ..maps()
    };
    let summaries = summaries_for(
        &[&offline, &switch, &mixed_offline, &mixed_online],
        &[],
        &sla30(),
        &maps,
    );
    assert_eq!(uncounted_orgs(&summaries), ["adatum", "Contoso"]);
}

/// The compliance table's aged column follows the per-band policy too.
#[test]
fn the_compliance_aged_column_uses_the_band_cutoffs() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let maps = maps();
    let current = vec![
        patch(1, "MANUAL", "CRITICAL", Some(10)),
        patch(1, "MANUAL", "IMPORTANT", Some(45)),
    ];
    let summaries = summaries_for(&[&d], &refs(&current), &sla30(), &maps);
    let flat = build_compliance(&summaries, &refs(&current), &by_id, &maps, &sla30());
    assert_eq!(
        flat[0].urgent_past_sla, 1,
        "30 days flat: only the Important"
    );
    let banded = SlaCutoffs::new(
        &policy(
            30,
            SlaBySeverity {
                critical: Some(7),
                important: Some(60),
                ..SlaBySeverity::default()
            },
        ),
        Timestamp::now(),
    );
    let per_band = build_compliance(&summaries, &refs(&current), &by_id, &maps, &banded);
    assert_eq!(
        per_band[0].urgent_past_sla, 1,
        "per band: only the Critical (10d > 7d; 45d < 60d)"
    );
    assert_eq!(per_band[0].urgent_pending, 2);
}

// --- Worst devices + offline backlog -------------------------------------------

#[test]
fn severity_breakdown_and_urgency_order_follow_the_bands() {
    let a = SeverityCounts {
        critical: 1,
        low: 9,
        ..Default::default()
    };
    let b = SeverityCounts {
        important: 5,
        ..Default::default()
    };
    assert_eq!(a.breakdown(), "Critical 1 · Low 9");
    assert_eq!(SeverityCounts::default().breakdown(), "");
    assert_eq!(
        a.cmp_urgency(&b),
        Ordering::Greater,
        "one Critical beats five Important"
    );
    assert_eq!(a.cmp_urgency(&a), Ordering::Equal);
    let mut c = SeverityCounts::default();
    for s in [
        crate::model::Severity::Critical,
        crate::model::Severity::Unknown,
        crate::model::Severity::Unknown,
    ] {
        c.add(s);
    }
    assert_eq!((c.critical, c.unknown, c.total()), (1, 2, 3));
}

/// Past SLA first, then the most urgent breakdown, then device id — and the
/// order is the same however the `HashMap` iterates.
#[test]
fn worst_devices_rank_deterministically() {
    let devices: Vec<Device> = (1..=5).map(|id| device(id, 10, "Windows 11")).collect();
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let current = vec![
        // 1: one past-SLA Low.
        patch(1, "MANUAL", "LOW", Some(45)),
        // 2: one fresh Critical, nothing past SLA.
        patch(2, "MANUAL", "CRITICAL", Some(1)),
        // 3: two past SLA.
        patch(3, "MANUAL", "OPTIONAL", Some(45)),
        patch(3, "MANUAL", "OPTIONAL", Some(90)),
        // 4: one past-SLA Critical — ties device 1 on past SLA, beats it on urgency.
        patch(4, "MANUAL", "CRITICAL", Some(45)),
        // 5: identical to 1, so only the id orders them.
        patch(5, "MANUAL", "LOW", Some(45)),
        // Not pending: ignored entirely.
        patch(2, "REJECTED", "CRITICAL", Some(400)),
    ];
    let (worst, offline) = build_device_backlogs(&refs(&current), &by_id, &maps(), &sla30());
    let order: Vec<i64> = worst.devices.iter().map(|d| d.device_id).collect();
    assert_eq!(order, [3, 4, 1, 5, 2]);
    assert_eq!(worst.devices_total, 5);
    assert!(offline.devices.is_empty());

    let three = &worst.devices[0];
    assert_eq!((three.past_sla, three.pending_total), (2, 2));
    assert_eq!(three.pending.optional, 2);
    assert_eq!(three.organization, "Contoso");
    assert_eq!(three.os_name.as_deref(), Some("Windows 11"));
    assert!(
        three.oldest_first_seen_ts < three.latest_collected_ts,
        "oldest is the 90-day record, latest the 45-day one"
    );
}

#[test]
fn the_device_lists_are_capped_but_count_every_device() {
    let devices: Vec<Device> = (1..=40).map(|id| device(id, 10, "Windows 11")).collect();
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let current: Vec<Patch> = (1..=40)
        .map(|id| patch(id, "MANUAL", "LOW", Some(1)))
        .collect();
    let (worst, _) = build_device_backlogs(&refs(&current), &by_id, &maps(), &sla30());
    assert_eq!(worst.devices.len(), DEVICE_BACKLOG_LIMIT);
    assert_eq!(worst.devices_total, 40);
    assert_eq!(worst.devices[0].device_id, 1, "ties fall to the lowest id");
}

/// The worst list is exactly the `rollup_device` population; the offline list is
/// the scoped, patchable, offline devices it leaves out — never a switch, never an
/// orphan, never an online device.
#[test]
fn worst_devices_use_the_rollup_population_and_offline_backlog_its_complement() {
    let online = device(1, 10, "Windows Server 2022");
    let mut offline = device(2, 10, "Windows Server 2022");
    offline.offline = Some(true);
    let mut offline_switch = device(3, 10, "Cisco IOS");
    offline_switch.offline = Some(true);
    offline_switch.node_class = Some("NMS_SWITCH".into());
    let mut online_switch = device(4, 10, "Cisco IOS");
    online_switch.node_class = Some("NMS_SWITCH".into());
    let devices = [online, offline, offline_switch, online_switch];
    let by_id: HashMap<i64, &Device> = devices.iter().map(|d| (d.id, d)).collect();
    let current: Vec<Patch> = [1, 2, 2, 3, 4, 999]
        .into_iter()
        .map(|id| patch(id, "MANUAL", "CRITICAL", Some(5)))
        .collect();
    let (worst, offline_list) = build_device_backlogs(&refs(&current), &by_id, &maps(), &sla30());
    assert_eq!(
        worst
            .devices
            .iter()
            .map(|d| d.device_id)
            .collect::<Vec<_>>(),
        [1]
    );
    assert_eq!(
        offline_list
            .devices
            .iter()
            .map(|d| (d.device_id, d.pending_total))
            .collect::<Vec<_>>(),
        [(2, 2)]
    );
    assert!(offline_list.devices[0].latest_collected.is_some());
}

// --- First seen → installed ----------------------------------------------------

#[test]
fn median_and_nearest_rank_percentile() {
    assert_eq!(median(&[5]), 5.0);
    assert_eq!(median(&[1, 3, 9]), 3.0, "odd: the middle value");
    assert_eq!(
        median(&[1, 3, 5, 9]),
        4.0,
        "even: the mean of the two middles"
    );
    assert_eq!(median(&[]), 0.0);
    let ten: Vec<i64> = (1..=10).collect();
    assert_eq!(nearest_rank(&ten, 90), 9);
    assert_eq!(nearest_rank(&[7], 90), 7);
    assert_eq!(nearest_rank(&[1, 2], 90), 2);
    assert_eq!(nearest_rank(&[], 90), 0);
}

fn installed_row(
    org: &str,
    sev: &'static str,
    rank: u8,
    seen: Option<i64>,
    at: Option<i64>,
) -> PatchRow {
    PatchRow {
        organization: org.into(),
        severity: sev,
        severity_rank: rank,
        status: "INSTALLED".into(),
        first_seen_ts: seen,
        installed_ts: at,
        ..failed_row(1, "srv1", "KB1", at)
    }
}

#[test]
fn time_to_install_measures_only_usable_installed_records() {
    const DAY: i64 = 86_400;
    let t0 = 1_780_000_000;
    let rows = vec![
        installed_row("Contoso", "Important", 6, Some(t0), Some(t0 + 2 * DAY)),
        installed_row("Contoso", "Critical", 7, Some(t0), Some(t0 + 4 * DAY)),
        installed_row("Fabrikam", "Critical", 7, Some(t0), Some(t0 + 10 * DAY)),
        // Excluded: missing either time, or installed before first seen.
        installed_row("Contoso", "Critical", 7, None, Some(t0)),
        installed_row("Contoso", "Critical", 7, Some(t0), None),
        installed_row("Contoso", "Critical", 7, Some(t0 + DAY), Some(t0)),
        // Not an install at all.
        failed_row(1, "srv1", "KB1", Some(t0)),
    ];
    let t = build_time_to_install(&rows, true);
    assert_eq!((t.installed_records, t.excluded_records), (6, 3));
    let overall = t.overall.as_ref().expect("three measured");
    assert_eq!(overall.samples, 3);
    assert_eq!(overall.median_days, 4.0);
    assert_eq!(overall.p90_days, 10.0);

    let orgs: Vec<(&str, usize, f64)> = t
        .by_organization
        .iter()
        .map(|l| (l.label.as_str(), l.samples, l.median_days))
        .collect();
    assert_eq!(orgs, [("Contoso", 2, 3.0), ("Fabrikam", 1, 10.0)]);
    let sevs: Vec<(&str, usize, f64)> = t
        .by_severity
        .iter()
        .map(|l| (l.label.as_str(), l.samples, l.median_days))
        .collect();
    assert_eq!(
        sevs,
        [("Critical", 2, 7.0), ("Important", 1, 2.0)],
        "most urgent band first"
    );
    assert_eq!(t.empty_reason(), None);
    assert_eq!(t.table_rows().len(), 1 + 2 + 2);
}

#[test]
fn time_to_install_says_why_it_is_empty() {
    let not_asked = build_time_to_install(&[], false);
    assert!(
        not_asked
            .empty_reason()
            .unwrap()
            .contains("Installed status")
    );
    let unusable = build_time_to_install(
        &[installed_row("Contoso", "Critical", 7, None, Some(1))],
        true,
    );
    assert!(unusable.overall.is_none());
    assert!(unusable.empty_reason().unwrap().contains("both"));
}

// --- Wording ---------------------------------------------------------------------

/// An empty scope's headline is "—", never the 100% an empty bucket computes, and
/// the exclusions are spelled with both counts only when both are present.
#[test]
fn the_headline_never_calls_an_empty_fleet_compliant() {
    let empty = ComplianceBucket::total(&[]);
    assert!(
        (empty.within_sla_pct - 100.0).abs() < 1e-9,
        "the bucket rule"
    );
    let h = headline_figures(&empty, 0, 0);
    assert_eq!(h[0].value, "\u{2014}");
    assert_eq!(h[0].detail, "no counted devices");
    assert_eq!(h[3].detail, "none");
    assert_eq!(headline_figures(&empty, 3, 0)[3].detail, "3 offline");
    assert_eq!(headline_figures(&empty, 0, 2)[3].detail, "2 non-patchable");
    for (n, want) in [
        (0, "0"),
        (42, "42"),
        (1_000, "1,000"),
        (12_300, "12,300"),
        (1_234_567, "1,234,567"),
    ] {
        assert_eq!(group_thousands(n), want);
    }
}

/// The definitions name the policy the numbers used, and mention No SLA only when a
/// band has it.
#[test]
fn the_definitions_follow_the_results_policy() {
    let families = PatchFamilies {
        os: true,
        software: false,
    };
    let none = calculation_notes(
        &policy(30, SlaBySeverity::default()),
        families,
        &FirstSeenTracking::default(),
    );
    let past = |notes: &[(&str, String)]| {
        notes
            .iter()
            .find(|(t, _)| *t == "Past SLA")
            .unwrap()
            .1
            .clone()
    };
    assert!(!past(&none).contains("No SLA"), "{}", past(&none));
    assert!(
        none.iter()
            .any(|(t, m)| *t == "Pending" && m.ends_with("OS patches only."))
    );
    assert!(
        none.iter()
            .any(|(t, m)| *t == "First seen" && m.starts_with("NinjaOne's record time"))
    );
    let exempt = calculation_notes(
        &SlaPolicy::default(),
        families,
        &FirstSeenTracking::default(),
    );
    assert!(
        past(&exempt).contains("no SLA: Optional"),
        "{}",
        past(&exempt)
    );
    assert!(past(&exempt).ends_with("but its patches still count as pending."));
}

/// A long list of organizations with no row is capped and says how many it left
/// out; one is named on its own.
#[test]
fn the_uncounted_orgs_note_caps_its_list() {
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

/// A percentage falls in the first band whose bound it reaches.
#[test]
fn the_within_sla_bands_split_at_95_and_80() {
    assert_eq!(pct_band(100.0), 0);
    assert_eq!(pct_band(95.0), 0);
    assert_eq!(pct_band(94.99), 1);
    assert_eq!(pct_band(80.0), 1);
    assert_eq!(pct_band(79.9), 2);
    assert_eq!(pct_band(0.0), 2);
}

/// The Needs Reboot list sorts over every flagged device before it is paged — the
/// frontend holds one page, so it could not — with ties left in the summary's
/// order, a blank cell last in either direction, and no sort at all the summary's
/// order untouched.
#[test]
fn the_reboot_list_is_sorted_over_every_flagged_device_then_paged() {
    let device =
        |id: i64, name: &str, reason: Option<&str>, pending: usize, flagged: bool| DeviceSummary {
            device_id: id,
            device_name: name.into(),
            organization: "Contoso".into(),
            location: None,
            device_role: None,
            os_name: None,
            node_class: None,
            needs_reboot: flagged,
            reboot_reason: reason.map(str::to_string),
            offline: false,
            pending_count: pending,
            rollup_scope: RollupScope::Included,
            pending_by_severity: Default::default(),
            past_sla: 0,
            urgent_past_sla: 0,
            failed_installs: None,
            last_contact: None,
            last_contact_ts: None,
            vulnerabilities: None,
        };
    let devices = [
        device(1, "alpha", Some("Windows Update"), 2, true),
        device(2, "Bravo", None, 9, true),
        device(3, "charlie", Some("component servicing"), 2, true),
        device(4, "delta", Some("Windows Update"), 30, false),
        device(5, "echo", Some(""), 0, true),
    ];
    let ids = |sort: Option<RebootSort>, offset, limit| -> Vec<i64> {
        reboot_page(&devices, sort, offset, limit)
            .iter()
            .map(|d| d.device_id)
            .collect()
    };
    let by = |key, desc| Some(RebootSort { key, desc });

    assert_eq!(ids(None, 0, 10), [1, 2, 3, 5], "only the flagged devices");
    assert_eq!(ids(None, 1, 2), [2, 3], "paged in the summary's order");

    assert_eq!(
        ids(by(RebootSortKey::PendingPatches, true), 0, 10),
        [2, 1, 3, 5],
        "most pending first; the tie keeps the summary's order"
    );
    assert_eq!(ids(by(RebootSortKey::PendingPatches, false), 0, 2), [5, 1]);
    assert_eq!(
        ids(by(RebootSortKey::Device, true), 0, 10),
        [5, 3, 2, 1],
        "names compare without case"
    );
    // A blank reason — absent or empty — is last whichever way the column runs.
    assert_eq!(
        ids(by(RebootSortKey::RebootReason, false), 0, 10),
        [3, 1, 2, 5]
    );
    assert_eq!(
        ids(by(RebootSortKey::RebootReason, true), 0, 10),
        [1, 3, 2, 5]
    );
    // The page is cut from the sorted list, not sorted within itself.
    assert_eq!(ids(by(RebootSortKey::PendingPatches, true), 1, 2), [1, 3]);
}

// ---- SLA age from the vendor's release date -------------------------------------

/// A pending patch first seen `seen` days ago whose vendor release date is `release`
/// days ago (`None` for no date).
fn released(seen: Option<i64>, release: Option<i64>) -> Patch {
    let mut p = patch(1, "MANUAL", "CRITICAL", seen);
    p.release_timestamp =
        release.map(|d| (Timestamp::now() - crate::model::days(d)).as_second() as f64);
    p
}

fn aged(p: &Patch, cutoffs: &SlaCutoffs) -> bool {
    cutoffs.is_aged(&PatchRecord::vendor(p))
}

#[test]
fn a_release_older_than_first_seen_makes_a_recent_detection_past_sla() {
    let c = sla30();
    assert!(!aged(&released(Some(2), None), &c));
    assert!(aged(&released(Some(2), Some(90)), &c));
}

#[test]
fn an_absent_null_or_unusable_release_date_ages_exactly_as_before() {
    let c = sla30();
    let mut zero = released(Some(2), None);
    zero.release_timestamp = Some(0.0);
    let mut negative = released(Some(2), None);
    negative.release_timestamp = Some(-1_000_000.0);
    // Truncates to second 0, which would read as 1970 and age a fresh patch.
    let mut fraction = released(Some(2), None);
    fraction.release_timestamp = Some(0.5);
    let decoded: Patch = serde_json::from_value(serde_json::json!({
        "deviceId": 1, "status": "MANUAL", "severity": "CRITICAL",
        "timestamp": (Timestamp::now() - crate::model::days(2)).as_second(),
        "releaseDate": null,
    }))
    .expect("decodes");
    let wrong_type: Patch = serde_json::from_value(serde_json::json!({
        "deviceId": 1, "status": "MANUAL", "severity": "CRITICAL",
        "timestamp": (Timestamp::now() - crate::model::days(2)).as_second(),
        "releaseDate": "2020-01-01",
    }))
    .expect("a string releaseDate must not fail the page");
    for p in [
        released(Some(2), None),
        zero,
        negative,
        fraction,
        decoded,
        wrong_type,
    ] {
        assert!(!aged(&p, &c));
        assert_eq!(
            PatchRecord::vendor(&p).sla_basis(),
            PatchRecord::vendor(&p).first_seen
        );
    }
    // Undated with nothing else still counts as past SLA.
    assert!(aged(&released(None, None), &c));
}

/// The count that stamps a run's history method: only a pending record whose release
/// date set its SLA age counts.
#[test]
fn only_a_pending_record_aged_from_its_release_date_is_counted() {
    let count = |ps: &[Patch]| {
        let rs: Vec<PatchRecord> = ps.iter().map(PatchRecord::vendor).collect();
        PatchRecord::count_aged_from_release(&rs)
    };
    // No release dates, and a release date later than first seen everywhere: no age moved.
    assert_eq!(count(&[released(Some(5), None), released(None, None)]), 0);
    assert_eq!(count(&[released(Some(50), Some(5))]), 0);
    // Earlier than first seen, or first seen absent.
    assert_eq!(
        count(&[released(Some(5), Some(50)), released(Some(5), None)]),
        1
    );
    assert_eq!(count(&[released(None, Some(50))]), 1);
    // A tiny release date reads as absent, so it moves nothing.
    let mut fraction = released(Some(5), None);
    fraction.release_timestamp = Some(0.5);
    assert_eq!(count(&[fraction]), 0);
    // An installed record is not pending.
    let mut installed = released(Some(5), Some(50));
    installed.status = Some("INSTALLED".into());
    assert_eq!(count(&[installed]), 0);
}

#[test]
fn a_future_or_later_release_date_changes_nothing() {
    let c = sla30();
    // Released in the future: a recent detection stays recent, an old one stays old.
    let mut future = released(Some(2), None);
    future.release_timestamp = Some((Timestamp::now() + crate::model::days(40)).as_second() as f64);
    assert!(!aged(&future, &c));
    assert_eq!(
        PatchRecord::vendor(&future).sla_basis(),
        PatchRecord::vendor(&future).first_seen
    );
    // Released after it was first seen (but still recent): the earlier detection wins.
    assert!(aged(&released(Some(90), Some(5)), &c));
    assert_eq!(
        PatchRecord::vendor(&released(Some(90), Some(5))).sla_basis(),
        PatchRecord::vendor(&released(Some(90), Some(5))).first_seen
    );
}

#[test]
fn an_undated_record_with_a_release_date_is_aged_from_it() {
    let c = sla30();
    assert!(!aged(&released(None, Some(5)), &c));
    assert!(aged(&released(None, Some(90)), &c));
}

#[test]
fn a_no_sla_band_is_never_aged_even_with_an_old_release_date() {
    let policy = SlaPolicy::default();
    let c = SlaCutoffs::new(&policy, Timestamp::now());
    let mut p = released(Some(2), Some(400));
    p.severity = Some("OPTIONAL".into());
    assert!(!aged(&p, &c), "Optional is No SLA by default");
}

#[test]
fn a_millisecond_release_date_ages_like_seconds() {
    let c = sla30();
    let mut p = released(Some(2), Some(90));
    p.release_timestamp = p.release_timestamp.map(|t| t * 1000.0);
    assert!(aged(&p, &c));
}

/// The histogram and the SLA read one clock: a record is in a bucket past the 30-day
/// edge exactly when a 30-day SLA calls it aged.
#[test]
fn the_age_histogram_and_is_aged_agree_for_the_same_record() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let c = sla30();
    for (seen, release) in [
        (Some(2), Some(90)),
        (Some(2), None),
        (None, Some(90)),
        (None, Some(5)),
        (Some(90), Some(5)),
        (Some(2), Some(-40)),
    ] {
        let p = released(seen, release);
        let buckets = build_age_buckets(&refs(std::slice::from_ref(&p)), &by_id, Timestamp::now());
        let past_30 = buckets[1..5].iter().map(|b| b.count).sum::<usize>() == 1;
        let unknown = buckets[5].count == 1;
        assert_eq!(
            aged(&p, &c),
            past_30 || unknown,
            "seen {seen:?}, release {release:?}"
        );
    }
}

#[test]
fn a_release_date_ages_the_histogram_but_not_first_seen() {
    let d = device(1, 10, "Windows Server 2022");
    let by_id = HashMap::from([(1, &d)]);
    let p = released(Some(2), Some(200));
    let r = PatchRecord::vendor(&p);
    let buckets = build_age_buckets(&[r], &by_id, Timestamp::now());
    assert_eq!(buckets[4].count, 1, "181+ from the release date");
    assert_eq!(
        r.first_seen,
        p.collected_at(),
        "detection time is untouched"
    );
    assert!(r.released.is_some());
}

// ---- the vendor's per-patch reboot flag ------------------------------------------

use crate::model::{RebootExpected, RebootRequired};

/// One OS record named `name` on `device_id`, carrying `flag` as the raw JSON value of
/// the vendor's `rebootRequired` (`None` leaves the key off). Decoded, not built, so
/// the lenient path is the one under test.
fn flagged(device_id: i64, name: &str, flag: Option<serde_json::Value>) -> Patch {
    let mut v = serde_json::json!({
        "deviceId": device_id, "name": name, "severity": "SECURITY",
        "status": "MANUAL", "timestamp": (Timestamp::now() - crate::model::days(2)).as_second(),
    });
    if let Some(f) = flag {
        v["rebootRequired"] = f;
    }
    serde_json::from_value(v).expect("a page never fails on the flag")
}

/// Rows for `os` and `sw` records over a Linux server (id 1) and a switch (id 3);
/// device 99 is in no scope.
fn reboot_rows(os: &[Patch], sw: &[Patch]) -> Vec<PatchRow> {
    let linux = Device {
        node_class: Some("LINUX_SERVER".into()),
        ..device(1, 10, "Ubuntu 22.04 LTS")
    };
    let switch = Device {
        node_class: Some("NMS_SWITCH".into()),
        ..device(3, 10, "Cisco IOS XE")
    };
    let by_id = HashMap::from([(1, &linux), (3, &switch)]);
    build_rows(
        &by_id,
        &maps(),
        &[
            PatchSource {
                records: &refs(os),
                type_label: OS_TYPE_LABEL,
                status_override: None,
                status_filter: None,
            },
            PatchSource {
                records: &refs(sw),
                type_label: SOFTWARE_TYPE_LABEL,
                status_override: None,
                status_filter: None,
            },
        ],
        &FilterParams::default().prepare(),
    )
}

fn expected_of(rows: &[PatchRow]) -> Vec<RebootExpected> {
    rows.iter().map(|r| r.reboot_expected).collect()
}

#[test]
fn a_vendor_flag_beats_the_name_estimate_and_fills_in_where_there_is_none() {
    use serde_json::json;
    let kernel = "linux-image-6.8.0-45-generic";
    let os = [
        flagged(1, kernel, Some(json!("NO"))),
        flagged(1, "Some Library 1.2", Some(json!("YES"))),
        flagged(1, "Another Library 3.4", Some(json!("MAYBE"))),
        flagged(1, "Third Library 5.6", Some(json!(" yes "))),
        flagged(1, "linux-image-6.8.0-46-generic", None),
    ];
    let rows = reboot_rows(&os, &[]);
    assert_eq!(
        expected_of(&rows),
        [
            RebootExpected::No,
            RebootExpected::Yes,
            RebootExpected::Maybe,
            RebootExpected::Yes,
            RebootExpected::Likely,
        ]
    );
}

#[test]
fn a_null_unknown_or_mistyped_flag_changes_nothing() {
    use serde_json::json;
    let kernel = "linux-image-6.8.0-45-generic";
    let bad = [
        json!(null),
        json!("PERHAPS"),
        json!(true),
        json!(1),
        json!([]),
    ];
    let os: Vec<Patch> = bad
        .into_iter()
        .map(|f| flagged(1, kernel, Some(f)))
        .collect();
    let rows = reboot_rows(&os, &[]);
    assert!(
        expected_of(&rows)
            .iter()
            .all(|e| *e == RebootExpected::Likely)
    );
    let plain = reboot_rows(
        &[flagged(1, "Some Library 1.2", Some(json!("PERHAPS")))],
        &[],
    );
    assert_eq!(expected_of(&plain), [RebootExpected::None]);
}

#[test]
fn a_vendor_flag_applies_to_software_and_out_of_scope_rows_but_the_estimate_does_not() {
    use serde_json::json;
    let kernel = "linux-image-6.8.0-45-generic";
    let sw = [
        flagged(1, "Google Chrome 141", Some(json!("YES"))),
        flagged(1, kernel, None),
    ];
    // Device 99 is in no scope, device 3 is a switch: the vendor's word still holds.
    let os = [
        flagged(99, "Orphan Update", Some(json!("MAYBE"))),
        flagged(3, "Switch Firmware", Some(json!("NO"))),
        flagged(3, kernel, None),
    ];
    let rows = reboot_rows(&os, &sw);
    assert_eq!(
        expected_of(&rows),
        [
            RebootExpected::Maybe,
            RebootExpected::No,
            RebootExpected::None,
            RebootExpected::Yes,
            RebootExpected::None,
        ]
    );
}

/// The name-estimate memo is keyed by (family, title); the vendor's flag varies per
/// record, so two devices sharing a title keep their own.
#[test]
fn devices_sharing_a_title_keep_their_own_vendor_flag() {
    use serde_json::json;
    let linux2 = Device {
        node_class: Some("LINUX_SERVER".into()),
        ..device(2, 10, "Ubuntu 22.04 LTS")
    };
    let linux1 = Device {
        node_class: Some("LINUX_SERVER".into()),
        ..device(1, 10, "Ubuntu 22.04 LTS")
    };
    let by_id = HashMap::from([(1, &linux1), (2, &linux2)]);
    let kernel = "linux-image-6.8.0-45-generic";
    let os = [
        flagged(1, kernel, Some(json!("NO"))),
        flagged(2, kernel, None),
        flagged(1, kernel, Some(json!("MAYBE"))),
    ];
    let rows = build_rows(
        &by_id,
        &maps(),
        &[PatchSource {
            records: &refs(&os),
            type_label: OS_TYPE_LABEL,
            status_override: None,
            status_filter: None,
        }],
        &FilterParams::default().prepare(),
    );
    let mut by_device: Vec<(i64, RebootExpected)> = rows
        .iter()
        .map(|r| (r.device_id, r.reboot_expected))
        .collect();
    by_device.sort_by_key(|(d, _)| *d);
    assert_eq!(by_device.len(), 3);
    assert!(by_device.contains(&(1, RebootExpected::No)));
    assert!(by_device.contains(&(1, RebootExpected::Maybe)));
    assert!(by_device.contains(&(2, RebootExpected::Likely)));
}

#[test]
fn a_group_folds_its_members_reboot_answers_strongest_first() {
    use RebootExpected::{Likely, Maybe, No, None as Unknown, Yes};
    let group_of = |members: &[RebootExpected]| {
        let rows: Vec<PatchRow> = members
            .iter()
            .enumerate()
            .map(|(i, e)| PatchRow {
                device_id: i as i64 + 1,
                reboot_expected: *e,
                ..failed_row(i as i64 + 1, "d", "KB1", None)
            })
            .collect();
        let groups = build_groups(&rows, GroupBy::Patch);
        assert_eq!(groups.len(), 1);
        groups[0].reboot_expected
    };
    assert_eq!(group_of(&[No, Yes, Unknown]), Yes);
    assert_eq!(group_of(&[Likely, Maybe, No]), Maybe);
    assert_eq!(group_of(&[No, Likely, Unknown]), Likely);
    assert_eq!(group_of(&[No, No]), No);
    assert_eq!(group_of(&[No, Unknown]), Unknown);
    assert_eq!(group_of(&[Unknown]), Unknown);
    assert_eq!(group_of(&[Maybe]), Maybe);
}

#[test]
fn the_vendor_flag_decodes_case_insensitively_into_the_model() {
    let decoded = |v: serde_json::Value| -> Option<RebootRequired> {
        serde_json::from_value::<Patch>(serde_json::json!({ "rebootRequired": v }))
            .expect("decodes")
            .reboot_required
    };
    assert_eq!(decoded("yes".into()), Some(RebootRequired::Yes));
    assert_eq!(decoded("No".into()), Some(RebootRequired::No));
    assert_eq!(decoded("MAYBE".into()), Some(RebootRequired::Maybe));
    assert_eq!(decoded("".into()), None);
    let missing: Patch = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(missing.reboot_required, None);
}
