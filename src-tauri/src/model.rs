use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Organization {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Location {
    pub id: i64,
    pub name: String,
    #[serde(default, rename = "organizationId")]
    pub organization_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Role {
    pub id: i64,
    pub name: String,
    #[serde(default, rename = "nodeClass")]
    pub node_class: Option<String>,
}

/// A NinjaOne device group — a saved search (`GET /groups`). Its membership is not on
/// the device records; it is read per query from `/group/{id}/device-ids`. Named
/// `DeviceGroup` because "group" already means the Patches table's grouping.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceGroup {
    pub id: i64,
    /// The spec does not require it; a nameless group is still selectable.
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsInfo {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "needsReboot")]
    pub needs_reboot: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: i64,
    #[serde(default)]
    pub system_name: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub organization_id: Option<i64>,
    #[serde(default)]
    pub location_id: Option<i64>,
    #[serde(default, alias = "roleId", alias = "role")]
    pub node_role_id: Option<i64>,
    #[serde(default)]
    pub node_class: Option<String>,
    #[serde(default)]
    pub offline: Option<bool>,
    #[serde(default)]
    pub os: Option<OsInfo>,
    /// `lastContact` on the `/v2/devices-detailed` records: when the agent last
    /// checked in, as epoch seconds (a fractional number on the wire). Read only for
    /// display — the device drill-down and the workbook's Devices sheet — and never
    /// to decide anything, since `offline` is the vendor's own verdict on reachability.
    /// Absent on a sparse record, which renders blank rather than as the epoch.
    #[serde(default)]
    pub last_contact: Option<f64>,
    /// NinjaOne's free-form `pendingRebootReason` for this device, merged in from
    /// `/queries/device-health` ([`apply_health`]) — `devices-detailed` does
    /// not carry it. Shown verbatim beside the reboot flag; `None` when the device
    /// reports none or the health feed could not be read.
    #[serde(skip)]
    pub pending_reboot_reason: Option<String>,
    /// NinjaOne Vulnerability Management's counts for this device, merged in from
    /// `/queries/device-health` ([`apply_health`]). `None` when it reports none, or
    /// when no device in the fleet has any.
    #[serde(skip)]
    pub vulnerabilities: Option<VulnCounts>,
}

/// One `GET /jobs` record: a job NinjaOne reports as running. Read for display only —
/// a dispatched action still resolves from `/activities`. `device` (a whole node
/// record) and `data` are not decoded, so a change to either cannot drop the row.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningJob {
    /// The activity series uid, shared with `Activity::series_uid`.
    #[serde(default)]
    pub uid: Option<String>,
    #[serde(default)]
    pub device_id: Option<i64>,
    #[serde(default)]
    pub job_type: Option<String>,
    #[serde(default)]
    pub job_status: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    /// The policy or configuration element that started it.
    #[serde(default)]
    pub source_name: Option<String>,
    #[serde(default)]
    pub create_time: Option<f64>,
    #[serde(default)]
    pub update_time: Option<f64>,
}

impl RunningJob {
    pub fn started_at(&self) -> Option<Timestamp> {
        self.create_time.and_then(unix_to_datetime)
    }

    pub fn updated_at(&self) -> Option<Timestamp> {
        self.update_time.and_then(unix_to_datetime)
    }
}

/// One `/queries/device-health` record, reduced to the fields this app reads. The
/// schema (`DeviceHealthSummary`) carries threat and alert counts as well; those are
/// not decoded, and the vulnerability counts are read leniently, so a vendor change
/// to any of them cannot fail the page.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceHealth {
    #[serde(default)]
    pub device_id: Option<i64>,
    #[serde(default)]
    pub pending_reboot_reason: Option<String>,
    #[serde(default, deserialize_with = "lenient_count")]
    pub critical_vulnerability_count: Option<u32>,
    #[serde(default, deserialize_with = "lenient_count")]
    pub high_vulnerability_count: Option<u32>,
    #[serde(default, deserialize_with = "lenient_count")]
    pub medium_vulnerability_count: Option<u32>,
    #[serde(default, deserialize_with = "lenient_count")]
    pub low_vulnerability_count: Option<u32>,
}

/// A count that is anything but a non-negative integer reads as absent rather than
/// failing the record.
fn lenient_count<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(v.and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok()))
}

/// Open vulnerabilities NinjaOne's Vulnerability Management holds for a device, by
/// severity — scanner data imported into NinjaOne, not anything this app computes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VulnCounts {
    pub critical: u32,
    pub high: u32,
    pub medium: u32,
    pub low: u32,
}

impl VulnCounts {
    fn of(h: &DeviceHealth) -> Option<Self> {
        let counts = [
            h.critical_vulnerability_count,
            h.high_vulnerability_count,
            h.medium_vulnerability_count,
            h.low_vulnerability_count,
        ];
        counts.iter().any(Option::is_some).then(|| Self {
            critical: counts[0].unwrap_or(0),
            high: counts[1].unwrap_or(0),
            medium: counts[2].unwrap_or(0),
            low: counts[3].unwrap_or(0),
        })
    }

    fn is_zero(self) -> bool {
        self == Self::default()
    }
}

/// Copies each device's health onto the inventory: its reboot reason (blank ones
/// skipped) and its vulnerability counts. Records for devices the inventory does not
/// hold are ignored.
///
/// The counts are dropped for every device when no device has any. A tenant that
/// imports no scanner data into NinjaOne would otherwise read as a fleet with zero
/// vulnerabilities, which is the one answer such a tenant cannot give.
pub fn apply_health(devices: &mut [Device], health: Vec<DeviceHealth>) {
    let mut reasons: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
    let mut vulns: std::collections::HashMap<i64, VulnCounts> = std::collections::HashMap::new();
    for h in health {
        let Some(id) = h.device_id else { continue };
        if let Some(counts) = VulnCounts::of(&h) {
            vulns.insert(id, counts);
        }
        if let Some(reason) = h.pending_reboot_reason.map(|r| r.trim().to_string())
            && !reason.is_empty()
        {
            reasons.insert(id, reason);
        }
    }
    let scanned = devices
        .iter()
        .any(|d| vulns.get(&d.id).is_some_and(|v| !v.is_zero()));
    for d in devices {
        d.pending_reboot_reason = reasons.get(&d.id).cloned();
        d.vulnerabilities = vulns.get(&d.id).copied().filter(|_| scanned);
    }
}

impl Device {
    /// [`Device::last_contact`] as a UTC instant, normalised the same way the patch
    /// timestamps are (a millisecond value is scaled down, not read as year 58000).
    pub fn last_contact_at(&self) -> Option<Timestamp> {
        self.last_contact.and_then(unix_to_datetime)
    }

    pub fn label(&self) -> &str {
        self.display_name
            .as_deref()
            .or(self.system_name.as_deref())
            .unwrap_or("(unnamed)")
    }

    pub fn os_name(&self) -> Option<String> {
        self.os_name_str().map(str::to_string)
    }

    /// Borrowing form of [`os_name`](Self::os_name). Preferred in per-patch loops:
    /// the owning variant allocates a `String` for every patch examined, including
    /// the majority that the filters immediately discard.
    pub fn os_name_str(&self) -> Option<&str> {
        self.os.as_ref().and_then(|o| o.name.as_deref())
    }

    pub fn needs_reboot(&self) -> bool {
        self.os
            .as_ref()
            .and_then(|o| o.needs_reboot)
            .unwrap_or(false)
    }

    pub fn is_offline(&self) -> bool {
        self.offline.unwrap_or(false)
    }

    /// Whether NinjaOne patch management can act on this device at all.
    ///
    /// Patch management covers Windows, macOS and Linux agents. Everything else in
    /// the inventory — network gear (`NMS_*`), cloud monitors, agentless VM
    /// hosts/guests, mobile devices — reports no patch records, so a zero pending
    /// count says nothing about it; scoring it compliant inflated the headline
    /// percentage by exactly the share of the fleet that cannot be patched. Written
    /// as an allow list so a class this crate has never seen fails toward
    /// *exclusion* — which every compliance surface states as a count — rather than
    /// toward a silently higher percentage. A device with no `nodeClass` at all is
    /// kept: there is nothing to prove it out on.
    pub fn is_patchable(&self) -> bool {
        match self.node_class.as_deref() {
            Some(class) => PATCHABLE_NODE_CLASSES
                .iter()
                .any(|c| c.eq_ignore_ascii_case(class)),
            None => true,
        }
    }
}

/// The `nodeClass` values NinjaOne patch management covers, from the spec's
/// `NodeClass` enum. See [`Device::is_patchable`].
pub const PATCHABLE_NODE_CLASSES: [&str; 6] = [
    "WINDOWS_SERVER",
    "WINDOWS_WORKSTATION",
    "LINUX_SERVER",
    "LINUX_WORKSTATION",
    "MAC",
    "MAC_SERVER",
];

/// Severity buckets returned by NinjaOne's patch feeds.
///
/// Mostly MSRC-aligned, but NinjaOne mixes in two of its own classifications that
/// are **not** MSRC severities and needed their own variants rather than being
/// forced into one: `security` (the largest bucket on a real OS feed — it says the
/// patch is a security update but not how urgent) and `recommended` (the
/// non-critical tier of third-party patch approval). Both previously fell through
/// to [`Unknown`](Self::Unknown), which sank them to the bottom of the severity
/// sort and made them vanish whenever the severity facet was active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Severity {
    Critical,
    Important,
    Security,
    Moderate,
    Recommended,
    Low,
    Optional,
    Unknown,
}

impl Severity {
    /// Every spelling NinjaOne sends and the variant it maps to. Compared with
    /// `eq_ignore_ascii_case` rather than by uppercasing the input: this runs for
    /// every patch in every rollup over a six-figure feed, and the uppercased copy was
    /// a `String` allocated only to be matched and dropped.
    const SPELLINGS: [(&'static str, Self); 11] = [
        ("CRITICAL", Self::Critical),
        ("IMPORTANT", Self::Important),
        ("HIGH", Self::Important),
        ("SECURITY", Self::Security),
        ("MODERATE", Self::Moderate),
        ("MEDIUM", Self::Moderate),
        ("RECOMMENDED", Self::Recommended),
        ("LOW", Self::Low),
        ("OPTIONAL", Self::Optional),
        ("NONE", Self::Optional),
        ("UNKNOWN", Self::Unknown),
    ];

    /// Whether `raw` is a value this build has no mapping for.
    ///
    /// Distinct from "maps to [`Unknown`](Self::Unknown)": NinjaOne really does send
    /// `unknown`, and an unrated patch is a legitimate state the severity facet can
    /// select. This is the *other* case — a value the vendor added that this build
    /// has never seen, which silently sinks to the bottom of the severity sort and
    /// disappears whenever the facet is active.
    ///
    /// It matters because the spec declares `severity` on the OS patch schemas as a
    /// free-form string with no enum (see `docs/api/ninjaone-surface.md`), so the vendor
    /// promises nothing about this vocabulary and the mapping cannot be exhaustive
    /// by construction. `build_rows` reports these once per distinct value.
    pub fn is_unmapped(raw: &str) -> bool {
        !raw.is_empty()
            && !Self::SPELLINGS
                .iter()
                .any(|(spelling, _)| spelling.eq_ignore_ascii_case(raw))
    }

    /// Case-insensitive, because NinjaOne returns two vocabularies on the same
    /// field: uppercase MSRC values (`CRITICAL`, `IMPORTANT`, `OPTIONAL`, `NONE`)
    /// alongside lowercase engine values (`critical`, `security`, `optional`,
    /// `recommended`, `unknown`). Anything else maps to [`Unknown`](Self::Unknown).
    pub fn from_raw(raw: &str) -> Self {
        Self::SPELLINGS
            .iter()
            .find(|(spelling, _)| spelling.eq_ignore_ascii_case(raw))
            .map_or(Self::Unknown, |(_, severity)| *severity)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Critical => "Critical",
            Self::Important => "Important",
            Self::Security => "Security",
            Self::Moderate => "Moderate",
            Self::Recommended => "Recommended",
            Self::Low => "Low",
            Self::Optional => "Optional",
            Self::Unknown => "Unknown",
        }
    }

    /// Higher = more urgent. Drives the severity sort and the severity facet's
    /// order; which bands are *urgent* is [`is_urgent`](Self::is_urgent).
    ///
    /// `Security` and `Recommended` sit **below** `Important`: both are NinjaOne
    /// classifications rather than MSRC urgency grades, so an MSRC-graded Important
    /// patch sorts above an ungraded security update. They still rank above
    /// `Unknown`, so they sort and filter as real severities.
    pub fn rank(self) -> u8 {
        match self {
            Self::Critical => 7,
            Self::Important => 6,
            Self::Security => 5,
            Self::Moderate => 4,
            Self::Recommended => 3,
            Self::Low => 2,
            Self::Optional => 1,
            Self::Unknown => 0,
        }
    }

    /// Whether a pending patch of this severity belongs to the urgent backlog the
    /// compliance tables count ("Urgent Pending" / "Urgent Past SLA"): Critical,
    /// Important or Security.
    ///
    /// Security is in even though it ranks below Important. NinjaOne's engine
    /// vocabulary (`critical`/`security`/`optional`/`recommended`/`unknown`) has no
    /// `important` at all, and `security` is the largest bucket on a real OS feed, so
    /// an Important-and-above threshold left an engine-graded fleet's urgent backlog
    /// at its Criticals alone — every monthly security update outside it.
    pub fn is_urgent(self) -> bool {
        self.rank() >= Self::Security.rank()
    }

    /// Every variant, at the index its [`rank`](Self::rank) names. The one list the
    /// rank-indexed tables are sized from and filled by (`SlaCutoffs` and
    /// `SeverityCounts::BANDS` are `[_; Severity::ALL.len()]`). A new variant goes
    /// here too, at its rank: `every_severity_the_feed_can_produce_is_in_all` fails
    /// until it does, because its rank would index past the array.
    pub const ALL: [Self; 8] = [
        Self::Unknown,
        Self::Optional,
        Self::Low,
        Self::Recommended,
        Self::Moderate,
        Self::Security,
        Self::Important,
        Self::Critical,
    ];
}

/// One patch record, from either family's feed.
///
/// The aliases here are the vendor's two spellings, not guesses. The OS schemas
/// (`DeviceOSPatchOutstanding`, `DeviceOSPatchInstall`) declare
/// `{ id, name, severity, status, type, installedAt, releaseDate, version, os,
/// rebootRequired, deviceId, timestamp, kbNumber }` (the install schema adds
/// `installErrors`), and the software schemas (`DeviceSoftwarePatch`,
/// `DeviceSoftwarePatchInstall`) declare
/// `{ id, productIdentifier, title, impact, status, type, installedAt, releaseDate,
/// version, architecture, os, vendor, rebootRequired, deviceId, timestamp }` (the
/// install schema adds `installErrors`). This reads only some of those (`rebootRequired`
/// and `releaseDate` among them). It once aliased
/// `productName`, `product`, `displayName`, `productVersion`, `ver`, `vendor`,
/// `publisher`, `severityLevel` and `priority` as well — none of which appears on
/// any of those schemas except `vendor`, which the software schemas declare and this
/// does not read. Speculative aliases are worse than none: they read as "the mapping
/// is covered" while no fixture and no CI gate can tell whether any of them ever bound.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    #[serde(default)]
    pub device_id: Option<i64>,
    /// OS schemas only. Third-party records carry no KB — no alias exists
    /// because no field on the software schemas holds one.
    #[serde(default)]
    pub kb_number: Option<String>,
    /// `name` on the OS schemas, `title` on the software schemas. Those are the
    /// only two keys either family declares for it. The schemas declare a `version`
    /// and the software ones a `vendor`, but this does not read them: the third-party
    /// feed folds the version into `title`
    /// ("Google Chrome 141.0.7390.55"), which is why a software row's display name
    /// is its title alone. The schemas' `type` is not bound either — the family is
    /// known from the endpoint, and nothing read it.
    #[serde(default, alias = "title")]
    pub name: Option<String>,
    /// `severity` on the OS schemas, `impact` on the software schemas — the
    /// software schema declares no `severity` property at all, so this alias is the
    /// only path by which a third-party patch is ever graded.
    #[serde(default, alias = "impact")]
    pub severity: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// When NinjaOne last collected/updated this patch record — **not** a patch
    /// release date.
    ///
    /// The spec declares `releaseDate` ("Patch release date") separately from
    /// `timestamp` ("Date/Time when data was collected/updated"); this field binds
    /// only `timestamp`, and `releaseDate` has its own field, [`Self::release_timestamp`].
    /// This field once aliased `releaseDate` too, so every consumer read a collection
    /// time as though it were a publication date — which made the SLA rollup compare
    /// *now* against a timestamp that is always recent and therefore report ~0 breaches
    /// on any fleet. The two must never share a field.
    ///
    /// For a *pending* patch this is the closest thing available to "how long have we
    /// known about this": the detection time that `PatchRecord::first_seen` starts from.
    #[serde(default, alias = "timestamp")]
    pub collected_timestamp: Option<f64>,
    /// The vendor's `releaseDate` ("Patch release date"). Read leniently: a missing
    /// key, `null` or any non-number is `None`, so a value of an unexpected type can
    /// never fail the page it arrives on.
    #[serde(default, alias = "releaseDate", deserialize_with = "lenient_number")]
    pub release_timestamp: Option<f64>,
    #[serde(default, alias = "installedAt")]
    pub installed_timestamp: Option<f64>,
    /// The vendor's `rebootRequired` for this patch. Read leniently: a missing key,
    /// `null`, an unknown string or a non-string is `None`, so a value of an unexpected
    /// shape can never fail the page it arrives on.
    #[serde(default, deserialize_with = "lenient_reboot_required")]
    pub reboot_required: Option<RebootRequired>,
    /// `productIdentifier` on the software schemas — the uuid of the third-party
    /// *product*, shared by every version of it. The OS schemas declare no such
    /// field, so OS records always leave it `None`. It is what lets the Patches view
    /// group "Google Chrome 141.0.7390.55" and "Google Chrome 141.0.7390.66" as one
    /// product instead of one group per version string (`rows::GroupBy::Product`).
    #[serde(default)]
    pub product_identifier: Option<String>,
}

impl Patch {
    pub fn severity_enum(&self) -> Severity {
        self.severity
            .as_deref()
            .map(Severity::from_raw)
            .unwrap_or(Severity::Unknown)
    }

    /// NinjaOne's own time on this record — when it "collected/updated" it, per the
    /// spec. Named for what the vendor says it is rather than what the rollups use it
    /// for: a rollup reads a record's *effective* first seen off
    /// [`PatchRecord`](crate::rows::PatchRecord), never this directly, so a reader
    /// that wants detection age cannot pick up a time that may refresh on every scan.
    pub fn collected_at(&self) -> Option<Timestamp> {
        self.collected_timestamp.and_then(unix_to_datetime)
    }

    /// When the vendor says the patch was released. `None` for an absent or non-finite
    /// value, and for one whose whole-second instant is not after the epoch: the time
    /// helper truncates to seconds, so a value in (0, 1) would read as 1970-01-01 and age
    /// a fresh patch. A zero is how a schema with no nullable date says "unknown".
    pub fn released_at(&self) -> Option<Timestamp> {
        self.release_timestamp
            .filter(|t| t.is_finite() && *t > 0.0)
            .and_then(unix_to_datetime)
            .filter(|d| d.as_second() > 0)
    }

    pub fn installed_at(&self) -> Option<Timestamp> {
        self.installed_timestamp.and_then(unix_to_datetime)
    }

    /// The operator-facing patch title — KB and name, joined — into a caller-owned
    /// buffer, which it clears first.
    ///
    /// Buffered rather than returning a `String` because the join calls it once per
    /// patch across the whole fleet purely to produce a key for the row interner, and
    /// the vast majority of those keys already exist. One reused buffer turns "a
    /// `String` allocated and dropped per row" into one allocation for the whole join.
    pub fn write_display_name(&self, buf: &mut String) {
        buf.clear();
        for field in [self.kb_number.as_deref(), self.name.as_deref()]
            .into_iter()
            .flatten()
        {
            if field.is_empty() {
                continue;
            }
            if !buf.is_empty() {
                buf.push_str(" · ");
            }
            buf.push_str(field);
        }
        if buf.is_empty() {
            buf.push_str("(unnamed patch)");
        }
    }
}

/// NinjaOne's own answer to "does installing this patch need a reboot": the
/// `rebootRequired` enum the patch schemas declare (`YES`, `NO`, `MAYBE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RebootRequired {
    Yes,
    No,
    Maybe,
}

/// `YES` / `NO` / `MAYBE` (trimmed, any case), or `None` for anything else.
fn lenient_reboot_required<'de, D>(d: D) -> Result<Option<RebootRequired>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => match s.trim().to_ascii_uppercase().as_str() {
            "YES" => Some(RebootRequired::Yes),
            "NO" => Some(RebootRequired::No),
            "MAYBE" => Some(RebootRequired::Maybe),
            _ => None,
        },
        _ => None,
    })
}

/// What a row or group says about whether its patch needs a reboot. It keeps the
/// vendor's word apart from the toolkit's own estimate, so a reader can tell which
/// one they are looking at. Unrelated to the device's `needs_reboot` flag and to
/// `ActionPlan::reboot_expected`.
///
/// On the wire it is a lowercase string tag: `"yes"`, `"maybe"`, `"no"` (NinjaOne's
/// `rebootRequired`), `"likely"` (the name estimate, [`crate::rows::reboot_likely`]) and
/// `"none"` (neither said anything, which is not the same as no reboot). The
/// declaration order is the group fold's priority, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RebootExpected {
    Yes,
    Maybe,
    Likely,
    No,
    None,
}

impl From<RebootRequired> for RebootExpected {
    fn from(v: RebootRequired) -> Self {
        match v {
            RebootRequired::Yes => Self::Yes,
            RebootRequired::No => Self::No,
            RebootRequired::Maybe => Self::Maybe,
        }
    }
}

/// A JSON number, or `None` for anything else (null, a string, an object).
fn lenient_number<'de, D>(d: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => n.as_f64(),
        _ => None,
    })
}

/// NinjaOne returns collection/install times as Unix **seconds**, but some endpoints
/// have historically returned **milliseconds** for `*At` fields. A seconds value
/// for any realistic date is below 1e11 (year 5138), so treat anything larger as
/// milliseconds — otherwise a millisecond value read as seconds lands past year
/// 9999, out of range, and the date is silently lost to SLA aging.
fn unix_to_datetime(ts: f64) -> Option<Timestamp> {
    let secs = if ts >= 1e11 { ts / 1000.0 } else { ts };
    Timestamp::from_second(secs as i64).ok()
}

/// One `DeviceSoftwarePatch` exactly as the vendor spec declares it, for tests.
///
/// A third-party record carries `title` and `impact` where an OS record carries
/// `name` and `severity`, carries a `productIdentifier` uuid, and carries **no**
/// `kbNumber`, `productName` or `productVersion` — those are on neither patch
/// schema. (`vendor` and `version` are declared, but this helper does not emit
/// them.) Every software fixture in this crate builds on this one
/// definition, because fixtures shaped to what the code expects rather than to what
/// NinjaOne sends prove only that the (possibly wrong) mapping works: that is the
/// `releaseDate` incident, and it is why the software feed's undercount survived a
/// green suite.
#[cfg(test)]
pub(crate) fn software_patch_json(
    device_id: i64,
    product_identifier: &str,
    title: &str,
    impact: &str,
    status: &str,
) -> serde_json::Value {
    serde_json::json!({
        "id": "3f2504e0-4f89-11d3-9a0c-0305e82c3301",
        "productIdentifier": product_identifier,
        "title": title,
        "impact": impact,
        "status": status,
        "type": "PATCH",
        "deviceId": device_id,
        "timestamp": 1_750_000_000.0,
    })
}

/// Patch family the operator wants to list. Selects which API endpoints to query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum PatchType {
    All,
    Os,
    Software,
}

impl PatchType {
    pub fn includes_os(self) -> bool {
        matches!(self, Self::All | Self::Os)
    }

    pub fn includes_software(self) -> bool {
        matches!(self, Self::All | Self::Software)
    }
}

/// Operator-facing patch status. `Installed` and `Failed` are install *results*,
/// sourced from the `*-patch-installs` history endpoints; `Pending`/`Approved`/
/// `Rejected` come from the current-patches feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum PatchStatus {
    Pending,
    Approved,
    Rejected,
    Installed,
    Failed,
}

impl PatchStatus {
    /// Every variant, for the tests that pin the two status vocabularies to the enum.
    #[cfg(test)]
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::Approved,
        Self::Rejected,
        Self::Installed,
        Self::Failed,
    ];

    /// The status string NinjaOne returns/accepts for this state. NinjaOne's
    /// `/queries/{os,software}-patches` use `MANUAL` for patches pending approval
    /// (its UI labels them "Pending"), so the operator-facing "Pending" maps to
    /// `MANUAL` — not the literal `PENDING`, which the API never returns.
    pub const fn api_value(self) -> &'static str {
        match self {
            Self::Pending => "MANUAL",
            Self::Approved => "APPROVED",
            Self::Rejected => "REJECTED",
            Self::Installed => "INSTALLED",
            Self::Failed => "FAILED",
        }
    }

    /// The inverse of [`api_value`](Self::api_value): which state a raw NinjaOne
    /// status names, or `None` for one this crate does not know (`status` has no
    /// enum in the spec). Exact match — the API has only ever spelled it upper-case.
    pub fn from_api_value(raw: &str) -> Option<Self> {
        match raw {
            "MANUAL" => Some(Self::Pending),
            "APPROVED" => Some(Self::Approved),
            "REJECTED" => Some(Self::Rejected),
            "INSTALLED" => Some(Self::Installed),
            "FAILED" => Some(Self::Failed),
            _ => None,
        }
    }

    /// The spelling a [`PatchRow::status`] carries for this state — the
    /// [`row_status`] vocabulary. It is the wire value except for `Pending`, which
    /// the rows show as `PENDING` (NinjaOne's own UI label) rather than `MANUAL`.
    pub const fn row_status(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            other => other.api_value(),
        }
    }

    /// The operator-facing name of this status — what the UI's Status facet calls
    /// it, and what an export's provenance block prints. Deliberately not
    /// [`api_value`](Self::api_value): `Pending` is NinjaOne's `MANUAL`, and an
    /// export that named the wire value would describe a filter the operator never
    /// recognizes selecting.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Approved => "Approved",
            Self::Rejected => "Rejected",
            Self::Installed => "Installed",
            Self::Failed => "Failed",
        }
    }

    /// Whether this status is sourced from the `*-patch-installs` history
    /// endpoints rather than the current-patches feed. Both `Installed` and
    /// `Failed` are install *results*: per the NinjaOne API, the current
    /// `/queries/{os,software}-patches` feed returns only patches "for which there
    /// were no installation attempts" (MANUAL/APPROVED/REJECTED), while the
    /// `*-patch-installs` history endpoints return the "successful and failed"
    /// records (status `INSTALLED`/`FAILED`). Routing `Failed` to the current feed
    /// is why a FAILED query returns nothing — it is never present there.
    pub fn is_install_history(self) -> bool {
        matches!(self, Self::Installed | Self::Failed)
    }
}

/// The [`PatchRow::status`] vocabulary, as constants so it can be matched on.
/// Every row status code compares against these rather than a literal: the row
/// spelling and the wire spelling differ for `Pending` (`PENDING` vs `MANUAL`), and
/// a hand-typed literal is how one site ends up reading the other vocabulary.
/// Only the states some site matches on are spelled out (an unused constant fails
/// the lint); add one from [`PatchStatus::row_status`] when a site needs it.
pub mod row_status {
    use super::PatchStatus;

    pub const REJECTED: &str = PatchStatus::Rejected.row_status();
    pub const INSTALLED: &str = PatchStatus::Installed.row_status();
    pub const FAILED: &str = PatchStatus::Failed.row_status();
    /// A record carrying no status of its own and no source-level override.
    pub const UNKNOWN: &str = "UNKNOWN";
}

/// One joined detail row: a single patch on a single device, enriched with the
/// device's organization/location/role/OS names. This is the export unit and the
/// table row shown in the UI.
///
/// Serialized to the frontend over IPC by the hand-written [`Serialize`] impl below:
/// field names MUST be camelCase to match `web-rs/src/types.rs`.
#[derive(Debug, Clone)]
pub struct PatchRow {
    pub device_id: i64,
    pub device_name: Arc<str>,
    pub organization: Arc<str>,
    pub location: Option<Arc<str>>,
    pub device_role: Option<Arc<str>>,
    pub os_name: Option<Arc<str>>,
    pub node_class: Option<Arc<str>>,
    /// The **device's** `os.needsReboot`: a reboot is pending on it right now,
    /// whatever this row's patch is. Exported as "Device Reboot Pending". It says
    /// nothing about whether *this* patch will need one — that is
    /// [`reboot_expected`](Self::reboot_expected).
    pub needs_reboot: bool,
    /// Whether installing this patch needs a reboot: NinjaOne's own `rebootRequired`
    /// when the record carries one, else the name estimate
    /// ([`crate::rows::reboot_likely`]) for an OS patch on a device of a known family.
    /// `None` means neither said anything, not "no reboot".
    pub reboot_expected: RebootExpected,
    /// Mirrors `Device::is_offline()`. Carried on the row so the frontend can show
    /// which selected devices an action would be *queued* for rather than run now.
    pub offline: bool,
    /// One of a two-value vocabulary supplied by the join itself, so it is borrowed
    /// rather than allocated per row.
    pub patch_type: &'static str,
    pub kb: Option<Arc<str>>,
    pub name: Arc<str>,
    /// [`Severity::label`] is already `&'static str`; a row does not need its own copy.
    pub severity: &'static str,
    pub severity_rank: u8,
    pub status: Arc<str>,
    /// When the patch was first seen (NinjaOne's report or this app's own record,
    /// whichever is earlier) — not when it was published. Unix seconds; the wire
    /// also carries it formatted as `firstSeenDate` (see the `Serialize` impl).
    pub first_seen_ts: Option<i64>,
    /// Unix seconds; the wire also carries it formatted as `installedDate`.
    pub installed_ts: Option<i64>,
    /// [`Patch::product_identifier`], shared across the row set like the other
    /// repeated strings. `None` on every OS row.
    pub product_identifier: Option<Arc<str>>,
    /// How many CVEs Microsoft lists this row's KB as fixing
    /// ([`crate::exploits::stamp_rows`]). `None` when the KB is not in the exploit
    /// data: a third-party or non-Windows patch, a non-security update, one older
    /// than the data window, or exploit data off or not yet downloaded.
    pub cve_count: Option<u32>,
    /// Those CVEs that are being exploited in the wild, per Microsoft or CISA's
    /// catalog, comma-joined and shared by every row of the KB. `None` when none are.
    pub exploited_cves: Option<Arc<str>>,
}

/// The one format a row date is shown in, on the wire and in the rollups.
pub const ROW_DATE_FORMAT: &str = "%Y-%m-%d %H:%M UTC";

/// `n` days of 24 hours. Panics past `i64` hours, as chrono's `Duration::days` did:
/// every caller clamps its window to `settings::MAX_WINDOW_DAYS` first, and a
/// window past that must stop loudly rather than wrap in a release build.
pub fn days(n: i64) -> SignedDuration {
    let hours = n.checked_mul(24).expect("a day window past i64 hours");
    SignedDuration::from_hours(hours)
}

/// `ts` (Unix seconds) in [`ROW_DATE_FORMAT`], or `None` when it is out of range.
pub fn format_row_ts(ts: i64) -> Option<String> {
    Timestamp::from_second(ts)
        .ok()
        .map(|t| t.strftime(ROW_DATE_FORMAT).to_string())
}

/// A row timestamp serialized as its [`ROW_DATE_FORMAT`] text, straight into the
/// output with no intermediate `String`.
struct RowDate(Option<i64>);

impl Serialize for RowDate {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.and_then(|ts| Timestamp::from_second(ts).ok()) {
            Some(t) => serializer.collect_str(&t.strftime(ROW_DATE_FORMAT)),
            None => serializer.serialize_none(),
        }
    }
}

/// Hand-written so `firstSeenDate` / `installedDate` are derived from the `*_ts`
/// fields at the edge. A row used to own both strings, formatted for every row of a
/// six-figure fleet and held for the life of the cached result, when only an IPC
/// page reads them — export, CSV and sort use the timestamps. The destructuring has
/// no `..`, so a new field fails to compile until it is put on the wire here.
impl Serialize for PatchRow {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let PatchRow {
            device_id,
            device_name,
            organization,
            location,
            device_role,
            os_name,
            node_class,
            needs_reboot,
            reboot_expected,
            offline,
            patch_type,
            kb,
            name,
            severity,
            severity_rank,
            status,
            first_seen_ts,
            installed_ts,
            product_identifier,
            cve_count,
            exploited_cves,
        } = self;
        let mut row = serializer.serialize_struct("PatchRow", 23)?;
        row.serialize_field("deviceId", device_id)?;
        row.serialize_field("deviceName", device_name)?;
        row.serialize_field("organization", organization)?;
        row.serialize_field("location", location)?;
        row.serialize_field("deviceRole", device_role)?;
        row.serialize_field("osName", os_name)?;
        row.serialize_field("nodeClass", node_class)?;
        row.serialize_field("needsReboot", needs_reboot)?;
        row.serialize_field("rebootExpected", reboot_expected)?;
        row.serialize_field("offline", offline)?;
        row.serialize_field("patchType", patch_type)?;
        row.serialize_field("kb", kb)?;
        row.serialize_field("name", name)?;
        row.serialize_field("severity", severity)?;
        row.serialize_field("severityRank", severity_rank)?;
        row.serialize_field("status", status)?;
        row.serialize_field("firstSeenDate", &RowDate(*first_seen_ts))?;
        row.serialize_field("installedDate", &RowDate(*installed_ts))?;
        row.serialize_field("firstSeenTs", first_seen_ts)?;
        row.serialize_field("installedTs", installed_ts)?;
        row.serialize_field("productIdentifier", product_identifier)?;
        row.serialize_field("cveCount", cve_count)?;
        row.serialize_field("exploitedCves", exploited_cves)?;
        row.end()
    }
}

/// How `POST /v2/device/{id}/reboot/{mode}` is addressed. `Forced` skips the
/// graceful-shutdown path, so it discards unsaved work — the UI gates it behind an
/// extra confirmation tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RebootMode {
    Normal,
    Forced,
}

impl RebootMode {
    /// The path segment NinjaOne expects.
    pub fn api_value(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Forced => "FORCED",
        }
    }
}

/// One entry from `GET /v2/activities`. Only the fields needed to resolve a
/// dispatched job are modelled; the feed carries far more.
///
/// The spec's `Activity` schema names three fields the terminal-state decision
/// depends on, and they are not interchangeable:
/// * `statusCode` — the enumerated lifecycle code (`STARTED`, `IN_PROCESS`,
///   `COMPLETED`, `CANCELLED`, `BLOCKED`, … for scripts; kind-prefixed codes such as
///   `PATCH_MANAGEMENT_APPLY_PATCH_COMPLETED` for the native actions).
/// * `status` — "Status description", free text, with no enum at all.
/// * `activityResult` — `SUCCESS` / `FAILURE` / `UNSUPPORTED` / `UNCOMPLETED` /
///   `MISSED`, the spec's enum (`docs/api/ninjaone-surface.md`). `SUCCESS` is a
///   success and `UNCOMPLETED` a timeout; every other value, `MISSED` included, is a
///   failure carrying that value's name.
///
/// This modelled only `status` and matched the *code* vocabulary against it, so on a
/// tenant where `status` really is a description, no job ever reached a terminal
/// state and every dispatch resolved by timeout instead. Both are read now, code
/// first, and the outcome comes from `activityResult` rather than from a `FAILED`
/// spelling that the code vocabulary does not contain.
#[derive(Debug, Clone, Deserialize)]
pub struct Activity {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default, rename = "activityType")]
    pub activity_type: Option<String>,
    /// The enumerated lifecycle code. Preferred over [`status`](Self::status).
    #[serde(default, rename = "statusCode")]
    pub status_code: Option<String>,
    /// The human-readable status description. Kept as a fallback because tenants
    /// have been observed returning the code here, which is what the previous
    /// version relied on exclusively.
    #[serde(default)]
    pub status: Option<String>,
    /// `SUCCESS` / `FAILURE` / `UNSUPPORTED` / `UNCOMPLETED` / `MISSED` (the spec's
    /// enum). `MISSED` is reported as a failure carrying that name.
    #[serde(default, rename = "activityResult")]
    pub activity_result: Option<String>,
    #[serde(default, rename = "activityTime")]
    pub activity_time: Option<f64>,
    /// Activity series uid — the correlator shared with `Job.uid` and, on some
    /// tenants, the `script/run` response.
    #[serde(default, rename = "seriesUid")]
    pub series_uid: Option<String>,
    /// The free-form payload. `data` is the spec's name for it; `result` is kept as
    /// an alias because that is the key this code originally read — and reading only
    /// a key the schema does not define meant `exit_code()` silently returned `None`
    /// for every job, which surfaced as "Completed, no exit code" rather than as an
    /// error.
    ///
    /// Kept as raw JSON and parsed only by [`exit_code`](Self::exit_code): a poll
    /// tick reads up to a page of activities per pending device, and almost none of
    /// them is the one a job settles on, so building a `Value` tree of every row's
    /// bag was work thrown away.
    #[serde(default, alias = "result")]
    pub data: Option<Box<RawValue>>,
}

/// The `statusCode`s that end a native scan, apply or reboot successfully.
///
/// NinjaOne does not move one activity from `STARTED` to `COMPLETED` for these: it
/// writes a separate activity per step (`PATCH_MANAGEMENT_APPLY_PATCH_STARTED`, the
/// per-patch `PATCH_MANAGEMENT_INSTALLED`, then `…_APPLY_PATCH_COMPLETED`), each
/// with its own kind-prefixed code from the spec's `statusCode` enum.
pub const NATIVE_COMPLETION_CODES: [&str; 5] = [
    "PATCH_MANAGEMENT_SCAN_COMPLETED",
    "PATCH_MANAGEMENT_APPLY_PATCH_COMPLETED",
    "SOFTWARE_PATCH_MANAGEMENT_SCAN_COMPLETED",
    "SOFTWARE_PATCH_MANAGEMENT_APPLY_PATCH_COMPLETED",
    "SYSTEM_REBOOTED",
];

/// Every `statusCode` that ends a native action: the completions plus the OS
/// patcher's run-level `PATCH_MANAGEMENT_FAILURE`. The per-patch
/// `…_INSTALL_FAILED` is deliberately absent — one KB failing does not end the run.
pub const NATIVE_END_CODES: [&str; 6] = [
    NATIVE_COMPLETION_CODES[0],
    NATIVE_COMPLETION_CODES[1],
    NATIVE_COMPLETION_CODES[2],
    NATIVE_COMPLETION_CODES[3],
    NATIVE_COMPLETION_CODES[4],
    "PATCH_MANAGEMENT_FAILURE",
];

/// How a terminal [`Activity`] turned out, decoupled from the `JobState` it maps to
/// so `model` stays free of the action domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityOutcome {
    Succeeded,
    TimedOut,
    /// Carries the code that explains it, for the job report.
    Failed(String),
}

impl Activity {
    /// The lifecycle code, preferring the enumerated field over the description.
    fn lifecycle(&self) -> Option<&str> {
        self.status_code.as_deref().or(self.status.as_deref())
    }

    /// Whether the activity has reached a state that will not change again.
    ///
    /// `CANCELED`/`CANCELLED` are both accepted (tenants spell it both ways), and
    /// `FAILED`/`TIMED_OUT` are kept even though the documented `statusCode` enum
    /// contains neither — dropping a spelling that a tenant might still emit would
    /// turn a finished job back into one that hangs to timeout.
    ///
    /// The native actions' end codes ([`NATIVE_END_CODES`]) count too: matching
    /// only the bare lifecycle codes meant every patch apply, scan and reboot
    /// resolved by timeout.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.lifecycle(),
            Some(
                "COMPLETED"
                    | "FAILED"
                    | "TIMED_OUT"
                    | "CANCELED"
                    | "CANCELLED"
                    | "BLOCKED"
                    | "EVALUATION_FAILURE"
            )
        ) || self
            .lifecycle()
            .is_some_and(|code| NATIVE_END_CODES.contains(&code))
    }

    /// How a terminal activity turned out, as a short code for the job report.
    ///
    /// `activityResult` is the field the spec gives an outcome enum, so it decides;
    /// the lifecycle code answers only when the result is absent. A `COMPLETED`
    /// activity carrying `FAILURE` is a failure, which the previous version — which
    /// read the lifecycle alone — reported as success.
    pub fn outcome(&self) -> ActivityOutcome {
        match self.activity_result.as_deref() {
            Some("SUCCESS") => return ActivityOutcome::Succeeded,
            Some("UNCOMPLETED") => return ActivityOutcome::TimedOut,
            Some(other) if !other.is_empty() => {
                return ActivityOutcome::Failed(other.to_string());
            }
            _ => {}
        }
        match self.lifecycle() {
            Some("COMPLETED") => ActivityOutcome::Succeeded,
            Some(code) if NATIVE_COMPLETION_CODES.contains(&code) => ActivityOutcome::Succeeded,
            Some("TIMED_OUT") => ActivityOutcome::TimedOut,
            Some(other) => ActivityOutcome::Failed(other.to_string()),
            None => ActivityOutcome::Failed("unknown terminal state".into()),
        }
    }

    pub fn exit_code(&self) -> Option<i32> {
        let data: Value = serde_json::from_str(self.data.as_ref()?.get()).ok()?;
        let v = &data;
        // Checked at the top level and one nesting down: `data` is an untyped bag
        // (`additionalProperties: true`), and tenants have been seen putting the
        // script result under `data.result` as well as directly on `data`.
        for bag in [Some(v), v.get("result")].into_iter().flatten() {
            for key in ["exitCode", "resultCode"] {
                if let Some(n) = bag.get(key).and_then(Value::as_i64) {
                    return Some(n as i32);
                }
            }
        }
        None
    }
}

/// A script variable declared on a library entry. The `name` is what NinjaOne
/// injects as an environment variable on the device.
#[derive(Debug, Clone, Deserialize)]
pub struct ScriptVariable {
    #[serde(default)]
    pub name: Option<String>,
}

/// One entry from `GET /v2/automation/scripts`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationScript {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub operating_systems: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub script_parameters: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub script_variables: Vec<ScriptVariable>,
}

/// The spec marks no field of the scripting shapes (`AutomationScript`,
/// `DeviceScriptingOptions`, `DeviceCredentialOptions`) required, and
/// `#[serde(default)]` covers only an absent key. Without this, one `null` list or
/// object fails the whole read: for the library that blocks every dry run and the
/// script picker; for the scripting options, the Run-as choices.
fn null_as_default<'de, D, T>(de: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(de)?.unwrap_or_default())
}

impl AutomationScript {
    /// Whether this script can be told which KBs to install — i.e. it declares a
    /// `kbAllowList` script variable or parameter. NinjaOne has no per-KB apply
    /// endpoint, so such a script is the only way to target specific patches. Only
    /// one may be offered per-KB targeting in the UI, or sent a list (`plan()` blocks
    /// it); anything else installs whatever the device needs, and pretending
    /// otherwise would misrepresent what runs.
    pub fn accepts_kb_allow_list(&self) -> bool {
        self.declares("kbAllowList")
    }

    /// The software counterpart of
    /// [`accepts_kb_allow_list`](Self::accepts_kb_allow_list): whether this script
    /// declares `productAllowListB64`, the list of titles a software remediation sends.
    pub fn accepts_product_allow_list(&self) -> bool {
        self.declares("productAllowListB64")
    }

    /// Whether this script can be told to preview — i.e. it declares a `dryRun`
    /// script variable or parameter (case-insensitive).
    ///
    /// A toolkit dry run only appends `dryRun=true` to the parameters; NinjaOne has
    /// no preview mode of its own. A script that never reads it runs for real, so
    /// `plan()` allows a dry run only for a script that declares it.
    pub fn accepts_dry_run(&self) -> bool {
        self.declares("dryRun")
    }

    /// Whether this script declares the input `name`, whatever its case.
    ///
    /// Whole names only: a variable must be *named* `name`, and a parameter line must
    /// contain it as a whole token (`-DryRun`, `dryRun=$true`), so a
    /// `NoDryRunSupport` flag cannot read as a declaration of `dryRun`.
    fn declares(&self, name: &str) -> bool {
        self.script_variables
            .iter()
            .filter_map(|v| v.name.as_deref())
            .any(|n| n.trim().eq_ignore_ascii_case(name))
            || self.script_parameters.iter().any(|p| {
                p.split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|token| token.eq_ignore_ascii_case(name))
            })
    }
}

/// A stored credential a device's scripts may run as (the spec's
/// `CredentialReference`). Its `type` (SNMP, BASIC, …) is not modelled: the Run-as
/// choice is by name, and NinjaOne refuses a credential it cannot use.
#[derive(Debug, Clone, Deserialize)]
pub struct CredentialReference {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
}

/// Credential choices available for `runAs` on a given device: the roles
/// (`system`, `loggedonuser`, the preferred-credential slots) and the individual
/// stored credentials, which `runAs` takes by id.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeviceCredentialOptions {
    #[serde(default, deserialize_with = "null_as_default")]
    pub roles: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub credentials: Vec<CredentialReference>,
}

/// Response of `GET /v2/device/{id}/scripting/options`.
///
/// Only the credential choices are modelled. The `scripts` array duplicates
/// `/automation/scripts` (which the picker already reads, and which is the only
/// source carrying `scriptVariables`), so deserializing it twice would buy nothing.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeviceScriptingOptions {
    #[serde(default, deserialize_with = "null_as_default")]
    pub credentials: DeviceCredentialOptions,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device with every optional field absent — the shape the feed actually
    /// sends for a sparsely-populated record.
    fn device() -> Device {
        Device {
            id: 1,
            system_name: None,
            display_name: None,
            organization_id: None,
            location_id: None,
            node_role_id: None,
            node_class: None,
            offline: None,
            os: None,
            last_contact: None,
            pending_reboot_reason: None,
            vulnerabilities: None,
        }
    }

    fn script() -> AutomationScript {
        AutomationScript {
            id: 1,
            name: None,
            description: None,
            active: None,
            language: None,
            operating_systems: Vec::new(),
            script_parameters: Vec::new(),
            script_variables: Vec::new(),
        }
    }

    #[test]
    fn patch_type_includes() {
        assert!(PatchType::All.includes_os() && PatchType::All.includes_software());
        assert!(PatchType::Os.includes_os() && !PatchType::Os.includes_software());
        assert!(!PatchType::Software.includes_os() && PatchType::Software.includes_software());
    }

    #[test]
    fn status_api_value_and_install_history_routing() {
        assert_eq!(PatchStatus::Pending.api_value(), "MANUAL");
        assert_eq!(PatchStatus::Installed.api_value(), "INSTALLED");
        assert_eq!(PatchStatus::Failed.api_value(), "FAILED");
        // Installed AND Failed are install results → history endpoints; the rest
        // come from the current-patches feed.
        assert!(PatchStatus::Installed.is_install_history());
        assert!(PatchStatus::Failed.is_install_history());
        assert!(!PatchStatus::Approved.is_install_history());
        assert!(!PatchStatus::Pending.is_install_history());
        assert!(!PatchStatus::Rejected.is_install_history());
    }

    /// `PatchStatus::ALL` drives the vocabulary tests, so it must list every
    /// variant: a new one breaks this match until it is given a slot in `ALL`.
    #[test]
    fn all_lists_every_status_once() {
        let slot = |s: PatchStatus| match s {
            PatchStatus::Pending => 0,
            PatchStatus::Approved => 1,
            PatchStatus::Rejected => 2,
            PatchStatus::Installed => 3,
            PatchStatus::Failed => 4,
        };
        for (i, s) in PatchStatus::ALL.into_iter().enumerate() {
            assert_eq!(slot(s), i, "{s:?}");
        }
    }

    /// `ALL` is what every rank-indexed table is sized from, so it must hold each
    /// variant at its rank. Driven from `SPELLINGS` rather than from `ALL` itself:
    /// a variant `from_raw` can produce is one a rollup will index with, so a new
    /// variant that is spelled but not listed fails here (its rank has no slot)
    /// instead of at `SlaCutoffs::cutoff_for` on the first patch that carries it.
    #[test]
    fn every_severity_the_feed_can_produce_is_in_all() {
        for (index, severity) in Severity::ALL.iter().enumerate() {
            assert_eq!(
                severity.rank() as usize,
                index,
                "{severity:?} sits at its rank"
            );
        }
        for (raw, severity) in Severity::SPELLINGS {
            let rank = severity.rank() as usize;
            assert!(
                rank < Severity::ALL.len(),
                "{raw} maps to {severity:?}, whose rank {rank} has no slot in ALL"
            );
            assert_eq!(Severity::ALL[rank], severity, "{raw} at its rank");
        }
    }

    #[test]
    fn severity_from_raw_maps_msrc_strings() {
        assert_eq!(Severity::from_raw("Critical"), Severity::Critical);
        assert_eq!(Severity::from_raw("important"), Severity::Important);
        assert_eq!(Severity::from_raw("garbage"), Severity::Unknown);
    }

    /// `docs/api/ninjaone-surface.md` records that `severity` on the OS patch schemas
    /// is a free-form string with no enum, so the vendor promises nothing about this
    /// vocabulary. `is_unmapped` separates "NinjaOne told us it is unrated" — a real,
    /// selectable state — from "NinjaOne sent something this build has never seen",
    /// which is the case worth a log line.
    #[test]
    fn an_unrated_patch_is_not_the_same_as_an_unrecognised_severity() {
        // Genuinely unrated: NinjaOne's own word for it, and the empty case.
        assert!(!Severity::is_unmapped("unknown"));
        assert!(!Severity::is_unmapped("UNKNOWN"));
        assert!(!Severity::is_unmapped(""));
        // Every alias the build handles.
        for raw in [
            "CRITICAL",
            "IMPORTANT",
            "HIGH",
            "SECURITY",
            "MODERATE",
            "MEDIUM",
            "RECOMMENDED",
            "LOW",
            "OPTIONAL",
            "NONE",
            "critical",
            "security",
        ] {
            assert!(!Severity::is_unmapped(raw), "{raw} is mapped");
        }
        // A value the vendor could add tomorrow. It maps to Unknown either way; the
        // point is that this build can tell it apart from a real "unknown" and say so.
        for raw in ["ELEVATED", "SEV1", "major"] {
            assert!(
                Severity::is_unmapped(raw),
                "{raw} should report as unmapped"
            );
            assert_eq!(Severity::from_raw(raw), Severity::Unknown);
        }
    }

    /// `HIGH`, `MEDIUM` and `NONE` are aliases the doc comment above `from_raw`
    /// never mentions, so nothing recorded that they were deliberate. They matter:
    /// an alias that stops mapping falls to `Unknown` (rank 0), which both sinks
    /// those patches below every other row and makes them unreachable from the
    /// severity facet — the failure mode reads as "those patches don't exist".
    #[test]
    fn severity_from_raw_maps_every_documented_alias() {
        for (raw, expected) in [
            ("HIGH", Severity::Important),
            ("high", Severity::Important),
            ("MEDIUM", Severity::Moderate),
            ("medium", Severity::Moderate),
            ("NONE", Severity::Optional),
            ("none", Severity::Optional),
        ] {
            assert_eq!(Severity::from_raw(raw), expected, "alias {raw}");
        }
    }

    /// Every value the frontend can offer in its severity facet must map to a
    /// distinct variant, or ticking it filters to nothing.
    #[test]
    fn every_facet_value_maps_to_its_own_severity() {
        for raw in [
            "CRITICAL",
            "IMPORTANT",
            "SECURITY",
            "MODERATE",
            "RECOMMENDED",
            "LOW",
            "OPTIONAL",
        ] {
            let sev = Severity::from_raw(raw);
            assert_ne!(
                sev,
                Severity::Unknown,
                "{raw} is offered as a facet value but maps to Unknown"
            );
            assert_eq!(
                sev.label().to_ascii_uppercase(),
                raw,
                "{raw} must round-trip through its label"
            );
        }
    }

    #[test]
    fn device_labels_prefer_display_name_and_degrade_to_a_placeholder() {
        let with_both = Device {
            display_name: Some("web-01.corp".into()),
            system_name: Some("WEB01".into()),
            ..device()
        };
        assert_eq!(with_both.label(), "web-01.corp");

        let system_only = Device {
            display_name: None,
            system_name: Some("WEB01".into()),
            ..device()
        };
        assert_eq!(system_only.label(), "WEB01");

        // Never blank: a nameless row is still actionable by id, and an empty cell
        // in the export reads as a broken join.
        assert_eq!(device().label(), "(unnamed)");
    }

    /// Both default to "no" on absent data. A missing `os.needsReboot` must not
    /// sweep a device into the reboot rollup, and a missing `offline` must not
    /// mark a reachable device as queued-only.
    #[test]
    fn device_flags_default_to_false_when_the_feed_omits_them() {
        assert!(!device().needs_reboot());
        assert!(!device().is_offline());
        assert_eq!(device().os_name(), None);
        assert_eq!(device().os_name_str(), None);

        let d = Device {
            offline: Some(true),
            os: Some(OsInfo {
                name: Some("Windows Server 2022".into()),
                needs_reboot: Some(true),
            }),
            ..device()
        };
        assert!(d.needs_reboot());
        assert!(d.is_offline());
        assert_eq!(d.os_name_str(), Some("Windows Server 2022"));
    }

    /// Per-KB targeting is possible *only* through a script declaring a
    /// `kbAllowList`; offering it for a script that doesn't would misrepresent what
    /// the run actually installs. The match is case- and whitespace-insensitive
    /// because the variable name is typed by hand in the NinjaOne library.
    #[test]
    fn kb_allow_list_is_detected_from_variables_or_parameters() {
        let via_variable = AutomationScript {
            script_variables: vec![ScriptVariable {
                name: Some("  KBAllowList ".into()),
            }],
            ..script()
        };
        assert!(via_variable.accepts_kb_allow_list());

        let via_parameter = AutomationScript {
            script_parameters: vec!["-kbAllowList $kbs".into()],
            ..script()
        };
        assert!(via_parameter.accepts_kb_allow_list());

        assert!(
            !script().accepts_kb_allow_list(),
            "a script declaring nothing must not be offered per-KB targeting"
        );
        let unrelated = AutomationScript {
            script_parameters: vec!["-Force".into()],
            script_variables: vec![ScriptVariable {
                name: Some("RebootAfter".into()),
            }],
            ..script()
        };
        assert!(!unrelated.accepts_kb_allow_list());

        // `plan()` sends a list on the strength of this, so a near miss is a no.
        for near in ["kbAllowListPath", "skipKbAllowList"] {
            let script = AutomationScript {
                script_parameters: vec![format!("-{near} x")],
                script_variables: vec![ScriptVariable {
                    name: Some(near.into()),
                }],
                ..script()
            };
            assert!(!script.accepts_kb_allow_list(), "{near}");
        }
    }

    /// The software list is a different variable: a script that takes one family's
    /// list says nothing about the other's.
    #[test]
    fn product_allow_list_is_detected_from_variables_or_parameters() {
        let var = |name: &str| AutomationScript {
            script_variables: vec![ScriptVariable {
                name: Some(name.into()),
            }],
            ..script()
        };
        assert!(var(" ProductAllowListB64 ").accepts_product_allow_list());
        let via_parameter = AutomationScript {
            script_parameters: vec!["-productAllowListB64 $list".into()],
            ..script()
        };
        assert!(via_parameter.accepts_product_allow_list());

        assert!(!script().accepts_product_allow_list(), "declares nothing");
        assert!(!var("productAllowList").accepts_product_allow_list());
        assert!(!var("kbAllowList").accepts_product_allow_list());
        assert!(!var("productAllowListB64").accepts_kb_allow_list());
    }

    /// A dry run is honest only for a script that reads `dryRun`; anything else
    /// runs for real under a "Dry run" label, so the match must not over-accept.
    #[test]
    fn dry_run_support_is_detected_from_a_declared_variable_or_parameter_token() {
        let var = |name: &str| AutomationScript {
            script_variables: vec![ScriptVariable {
                name: Some(name.into()),
            }],
            ..script()
        };
        let param = |line: &str| AutomationScript {
            script_parameters: vec![line.into()],
            ..script()
        };
        assert!(var("dryRun").accepts_dry_run());
        assert!(var("  DRYRUN ").accepts_dry_run());
        assert!(param("-DryRun").accepts_dry_run());
        assert!(param("kbAllowList=$kbs dryRun=$true").accepts_dry_run());

        assert!(!script().accepts_dry_run(), "declares nothing");
        assert!(!var("dryRunMode").accepts_dry_run(), "a different variable");
        assert!(
            !param("-NoDryRunSupport").accepts_dry_run(),
            "a substring is not a declaration"
        );
        assert!(!var("kbAllowList").accepts_dry_run());
    }

    #[test]
    fn severity_from_raw_maps_ninjaones_own_classifications() {
        // Both vocabularies arrive on the same field, in both cases. `security` is
        // the largest bucket on a real OS feed and `recommended` is the third-party
        // non-critical tier; before they were mapped, both fell to Unknown — rank 0,
        // so they sorted below every other patch and the severity facet dropped them.
        assert_eq!(Severity::from_raw("security"), Severity::Security);
        assert_eq!(Severity::from_raw("SECURITY"), Severity::Security);
        assert_eq!(Severity::from_raw("recommended"), Severity::Recommended);
        assert_eq!(Severity::from_raw("RECOMMENDED"), Severity::Recommended);
        // NinjaOne's literal "unknown" still means unknown.
        assert_eq!(Severity::from_raw("unknown"), Severity::Unknown);
    }

    #[test]
    fn ninjaone_classifications_rank_below_important_but_above_unknown() {
        for sev in [Severity::Security, Severity::Recommended] {
            assert!(sev.rank() < Severity::Important.rank());
            assert!(sev.rank() > Severity::Unknown.rank());
        }
        // Urgency is its own rule, not the sort order: Security is urgent (it is the
        // engine vocabulary's only grade between critical and optional), Recommended
        // and Moderate are not.
        let urgent: Vec<Severity> = Severity::ALL
            .into_iter()
            .filter(|s| s.is_urgent())
            .collect();
        assert_eq!(
            urgent,
            [Severity::Security, Severity::Important, Severity::Critical]
        );
        // The ordering the table sorts by stays strictly descending.
        let ranks: Vec<u8> = [
            Severity::Critical,
            Severity::Important,
            Severity::Security,
            Severity::Moderate,
            Severity::Recommended,
            Severity::Low,
            Severity::Optional,
            Severity::Unknown,
        ]
        .iter()
        .map(|s| s.rank())
        .collect();
        assert!(
            ranks.windows(2).all(|w| w[0] > w[1]),
            "severity ranks must be strictly descending: {ranks:?}"
        );
    }

    fn patch_collected_at(ts: f64) -> Patch {
        Patch {
            device_id: None,
            kb_number: None,
            name: None,
            severity: None,
            status: None,
            collected_timestamp: Some(ts),
            release_timestamp: None,
            reboot_required: None,
            installed_timestamp: None,
            product_identifier: None,
        }
    }

    /// A row date the clock cannot hold is blank, not a five-digit year and not a
    /// crash. jiff's last instant is 9999-12-30 22:00 UTC: it keeps a day of
    /// headroom so every instant converts to any UTC offset.
    #[test]
    fn a_row_date_past_year_9999_is_blank() {
        assert_eq!(
            format_row_ts(1_782_907_200).as_deref(),
            Some("2026-07-01 12:00 UTC")
        );
        let last = Timestamp::MAX.as_second();
        assert_eq!(format_row_ts(last).as_deref(), Some("9999-12-30 22:00 UTC"));
        assert_eq!(format_row_ts(last + 1), None);
        assert_eq!(format_row_ts(253_402_300_800), None);
    }

    /// The day windows are clamped to `MAX_WINDOW_DAYS` before they get here; past
    /// that, `days` must stop loudly, as chrono did, rather than wrap in a release
    /// build and age every patch against a nonsense date.
    #[test]
    #[should_panic]
    fn an_overflowing_day_count_panics_rather_than_wrapping() {
        let _ = days(i64::MAX);
    }

    #[test]
    fn millisecond_collected_timestamp_normalizes_to_seconds() {
        let secs = 1_700_000_000.0; // 2023-11-14, comfortably in Unix-seconds range
        let from_secs = patch_collected_at(secs).collected_at();
        let from_millis = patch_collected_at(secs * 1000.0).collected_at();
        assert!(from_secs.is_some());
        assert_eq!(
            from_secs, from_millis,
            "a millisecond value must map to the same instant as seconds"
        );
    }

    fn decoded(release: Option<serde_json::Value>) -> Patch {
        let mut v = serde_json::json!({ "deviceId": 1, "timestamp": 1_750_000_000.0 });
        if let Some(r) = release {
            v["releaseDate"] = r;
        }
        serde_json::from_value(v).expect("the page must decode whatever releaseDate holds")
    }

    /// `releaseDate` is read under the vendor's key into its own field, never into the
    /// collection time that `timestamp` fills.
    #[test]
    fn release_date_binds_its_own_field_not_the_collection_time() {
        let p = decoded(Some(serde_json::json!(1_700_000_000.0)));
        assert_eq!(p.release_timestamp, Some(1_700_000_000.0));
        assert_eq!(p.collected_timestamp, Some(1_750_000_000.0));
        assert_ne!(p.released_at(), p.collected_at());
    }

    #[test]
    fn a_missing_null_or_non_numeric_release_date_is_none_and_never_fails_the_page() {
        for v in [
            None,
            Some(serde_json::Value::Null),
            Some(serde_json::json!("2024-05-01")),
            Some(serde_json::json!("1700000000")),
            Some(serde_json::json!(true)),
            Some(serde_json::json!({ "a": 1 })),
            Some(serde_json::json!([1])),
        ] {
            let p = decoded(v.clone());
            assert_eq!(p.release_timestamp, None, "{v:?}");
            assert_eq!(p.released_at(), None, "{v:?}");
        }
    }

    #[test]
    fn a_zero_negative_or_non_finite_release_date_is_none() {
        for v in [
            0.0,
            0.5,
            0.0001,
            -5.0,
            -1_700_000_000.0,
            f64::NAN,
            f64::INFINITY,
        ] {
            let mut p = decoded(None);
            p.release_timestamp = Some(v);
            assert_eq!(p.released_at(), None, "{v}");
        }
    }

    #[test]
    fn a_millisecond_release_date_normalizes_to_seconds() {
        let secs = decoded(Some(serde_json::json!(1_700_000_000.0))).released_at();
        let millis = decoded(Some(serde_json::json!(1_700_000_000_000.0))).released_at();
        assert!(secs.is_some());
        assert_eq!(secs, millis);
    }
}
