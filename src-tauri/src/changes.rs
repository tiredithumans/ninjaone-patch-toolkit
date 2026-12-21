//! "Changed since last run": which patches became pending, stopped being pending,
//! or newly failed between this query and the previous *comparable* one.
//!
//! `history` answers "is the backlog shrinking" with one rollup line per query; it
//! deliberately holds no rows, so it cannot say *which* patches moved. This module
//! keeps the smallest thing that can: per scope, the set of `(device, patch)`
//! identities that were pending and that had failed on the last stored run, plus
//! enough display text for the pending ones that a resolved patch — absent from the
//! current rows by definition — can still be listed by name.
//!
//! **Comparable** means same tenant, same facets ([`scope_key`]: the
//! `QueryScope::fingerprint`, the patch families and the install lookback). Diffing
//! org A against org B would report org A's whole backlog as resolved.
//!
//! One file per scope under `run-snapshots/`, rewritten atomically after a result
//! wins the cache, capped by count and bytes (oldest mtime evicted first).
//! Best-effort throughout, like `history`: a failed snapshot costs the next run
//! its diff, never the operator their fleet.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::model::{PatchRow, PatchStatus, row_status};
use crate::paths;
use crate::rows::{PatchFamilies, TableCell, TableColumn, cmp_ci};

const SNAPSHOT_DIR: &str = "run-snapshots";

/// Bumped when the on-disk shape changes — or when [`write_row_key`] does, since a
/// baseline keyed the old way would report every changed key as resolved and new —
/// so a file of another version reads as "no previous run" rather than as a
/// misparsed one. 2: third-party patches keyed by product, not title.
const SNAPSHOT_VERSION: u32 = 2;

/// Scopes remembered at once. An operator flips between a handful of saved presets;
/// twenty covers that with room, and each extra scope is one more file to keep.
const MAX_SNAPSHOTS: usize = 20;

/// Byte budget for the whole directory. A whole-fleet third-party scope can hold a
/// six-figure pending set (~11 bytes an item), so the count cap alone does not bound
/// the disk. The newest snapshot is always kept, even alone over budget.
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// Identities one snapshot will hold. Past this the run is reported as too large to
/// track rather than written as a multi-hundred-megabyte file.
const MAX_ITEMS: usize = 1_000_000;

/// Entries per list on the wire. The counts are always exact; the lists are for
/// reading, and a six-figure "resolved" list is not read.
pub const CHANGE_LIST_LIMIT: usize = 200;

/// Serializes every write + prune in this process: two overlapping queries of
/// different scopes must not have one's prune delete the other's temp file.
static SNAPSHOT_LOCK: Mutex<()> = Mutex::new(());

/// The snapshot this process wrote last, held so the next run of the same scope
/// diffs against it without re-reading and re-parsing the file.
///
/// Every query loaded its baseline from disk, including an auto-refresh tick or a
/// re-filter over the warm cache that fetched nothing — a read and a full JSON parse
/// of up to a million items on the path between the fetch and the summary. The
/// common case is the same scope again (a refresh cadence), so one slot covers it;
/// a different scope still reads its file. Bounded to the one snapshot, which
/// [`MAX_ITEMS`] already caps.
struct LastSaved(Mutex<Option<Arc<RunSnapshot>>>);

impl LastSaved {
    const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn remember(&self, snapshot: Arc<RunSnapshot>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
    }

    /// The remembered snapshot, if it is this tenant's and scope's.
    fn get(&self, tenant: &str, scope: &str) -> Option<Arc<RunSnapshot>> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|s| s.tenant == tenant && s.scope == scope)
            .cloned()
    }
}

static LAST_SAVED: LastSaved = LastSaved::new();

/// The one definition of "the same patch" across runs. Everything that compares
/// runs goes through it — the changes diff here and the first-seen ledger
/// (`crate::first_seen`), which builds the same key from a raw record with
/// [`write_patch_key`] — so the two can never disagree about identity.
///
/// An OS patch is its KB (normalized: NinjaOne spells it with and without the `KB`
/// prefix). A third-party patch is its **product** (`productIdentifier`, shared by
/// every version), so "Chrome 141.0.7390.55" superseded by "…66" is still the one
/// pending Chrome update — keyed by title, each new version restarted its age and a
/// device that never updated Chrome never went past SLA. A record with neither falls
/// back to its title.
///
/// Into a caller-owned buffer, which it clears first: the snapshot keys every row
/// of a seven-figure result, and a `String` per row was most of what building one
/// cost.
pub fn write_row_key(buf: &mut String, row: &PatchRow) {
    write_patch_key(
        buf,
        row.patch_type,
        row.kb.as_deref(),
        &row.name,
        row.product_identifier.as_deref(),
    );
}

/// [`write_row_key`] as an owned `String`, for tests that compare identities.
#[cfg(test)]
pub fn patch_key(row: &PatchRow) -> String {
    let mut key = String::new();
    write_row_key(&mut key, row);
    key
}

/// [`write_row_key`] into a caller-owned buffer, which it clears first, from the parts
/// a raw record and a row both carry: the family label (`OS`/`SOFTWARE`), the KB,
/// the display name (`Patch::write_display_name`, which is what a row's `name` is)
/// and the product identifier. Buffered because the ledger keys every pending record
/// of a six-figure feed.
pub fn write_patch_key(
    buf: &mut String,
    patch_type: &str,
    kb: Option<&str>,
    display_name: &str,
    product: Option<&str>,
) {
    buf.clear();
    let kb = kb
        .map(str::trim)
        .map(|k| {
            k.strip_prefix("KB")
                .or_else(|| k.strip_prefix("kb"))
                .unwrap_or(k)
        })
        .filter(|k| !k.is_empty());
    let product = product.map(str::trim).filter(|p| !p.is_empty());
    buf.push_str(patch_type);
    buf.push('|');
    match (kb, product) {
        (Some(kb), _) if patch_type == "OS" => {
            buf.push_str("kb");
            push_lowercase(buf, kb);
        }
        (_, Some(product)) if patch_type == "SOFTWARE" => {
            buf.push_str("product:");
            push_lowercase(buf, product);
        }
        _ => push_lowercase(buf, display_name.trim()),
    }
}

/// Appends `s` lowercased, without a temporary `String` for the common ASCII case.
fn push_lowercase(buf: &mut String, s: &str) {
    if s.is_ascii() {
        buf.extend(s.chars().map(|c| c.to_ascii_lowercase()));
    } else {
        buf.push_str(&s.to_lowercase());
    }
}

/// Which side of the diff a row lands on, from its display status (`PENDING` is
/// NinjaOne's `MANUAL`). Mirrors `rows::is_pending`'s exclude list, except that a
/// `FAILED` row is its own category: it is the "newly failed" signal, and counting
/// it as pending too would list one failure in two places.
fn category(status: &str) -> Option<Category> {
    match status {
        row_status::FAILED => Some(Category::Failed),
        row_status::INSTALLED | row_status::REJECTED => None,
        _ => Some(Category::Pending),
    }
}

#[derive(Clone, Copy)]
enum Category {
    Pending,
    Failed,
}

/// The file-name half of a scope: everything that shapes which identities a run can
/// see. The facet fingerprint already covers device scope, statuses and patch
/// facets; the families and the install lookback are the two inputs it leaves out.
/// The lookback only matters when installs were fetched, so it is omitted otherwise
/// — changing it on a Pending-only query must not orphan that scope's baseline.
pub fn scope_key(fingerprint: &str, families: PatchFamilies, install_days: Option<i64>) -> String {
    let installs = install_days.map(|d| d.to_string()).unwrap_or_default();
    serde_json::to_string(&[
        ("facets", fingerprint.to_string()),
        ("os", families.os.to_string()),
        ("sw", families.software.to_string()),
        ("installs", installs),
    ])
    .unwrap_or_default()
}

/// A device in a snapshot: its id (the identity) and name (for display).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SnapDevice(i64, String);

/// A patch in a snapshot, once per distinct [`write_row_key`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapPatch {
    key: String,
    patch_type: String,
    kb: Option<String>,
    name: String,
    severity: String,
    rank: u8,
}

/// What one run observed, in comparable form. Items are `(device index, patch
/// index)` into the two tables, so a device or title repeated across a thousand
/// rows is stored once.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSnapshot {
    version: u32,
    /// Instance + client id the rows were fetched under. Checked on load, so a
    /// tenant switch can never diff against another tenant's fleet even if two
    /// scope hashes collided.
    tenant: String,
    scope: String,
    /// `QueryResult::generated_at` of the run — the "since <time>" the next diff
    /// prints.
    pub at: String,
    tracks_pending: bool,
    tracks_failed: bool,
    devices: Vec<SnapDevice>,
    patches: Vec<SnapPatch>,
    pending: Vec<(u32, u32)>,
    failed: Vec<(u32, u32)>,
}

impl RunSnapshot {
    /// Projects the detail rows. The rows already carry every facet (scope, status,
    /// severity, search, first-seen window), so the diff describes exactly the
    /// population the Patches tab lists.
    pub fn build(
        rows: &[PatchRow],
        tenant: &str,
        scope: String,
        at: &str,
        statuses: &[PatchStatus],
    ) -> Self {
        let mut devices = Vec::new();
        let mut device_ix: HashMap<i64, u32> = HashMap::new();
        let mut patches = Vec::new();
        let mut patch_ix: HashMap<String, u32> = HashMap::new();
        let mut pending = Vec::new();
        let mut failed = Vec::new();
        // One key buffer for the whole pass: a key is allocated only for a patch the
        // table has not seen, not once per row of a seven-figure result.
        let mut key = String::new();
        for row in rows {
            let Some(cat) = category(&row.status) else {
                continue;
            };
            let d = *device_ix.entry(row.device_id).or_insert_with(|| {
                devices.push(SnapDevice(row.device_id, row.device_name.to_string()));
                (devices.len() - 1) as u32
            });
            write_row_key(&mut key, row);
            let p = match patch_ix.get(key.as_str()) {
                Some(&p) => p,
                None => {
                    patches.push(SnapPatch {
                        key: key.clone(),
                        patch_type: row.patch_type.to_string(),
                        kb: row.kb.as_deref().map(str::to_string),
                        name: row.name.to_string(),
                        severity: row.severity.to_string(),
                        rank: row.severity_rank,
                    });
                    let p = (patches.len() - 1) as u32;
                    patch_ix.insert(key.clone(), p);
                    p
                }
            };
            match cat {
                Category::Pending => pending.push((d, p)),
                Category::Failed => failed.push((d, p)),
            };
        }
        // Sorted and de-duplicated rather than collected through a `HashSet`: the
        // same set, without hashing every item of a seven-figure result.
        pending.sort_unstable();
        pending.dedup();
        failed.sort_unstable();
        failed.dedup();
        Self {
            version: SNAPSHOT_VERSION,
            tenant: tenant.to_string(),
            scope,
            at: at.to_string(),
            tracks_pending: statuses
                .iter()
                .any(|s| matches!(s, PatchStatus::Pending | PatchStatus::Approved)),
            tracks_failed: statuses.contains(&PatchStatus::Failed),
            devices,
            patches,
            pending,
            failed,
        }
    }

    /// Whether this run is past [`MAX_ITEMS`] and so will not be written.
    pub fn too_large(&self) -> bool {
        self.pending.len() + self.failed.len() > MAX_ITEMS
    }

    /// `items` as `(identity, index pair)`, sorted by identity. The identity is the
    /// device id and a patch id from `patch_id`, which maps this snapshot's patch
    /// index into a numbering both snapshots of a diff share, so the two compare as
    /// integers instead of hashing a key string per item. An index that is out of
    /// range (a damaged file) is skipped.
    fn identities(
        &self,
        items: &[(u32, u32)],
        patch_id: impl Fn(u32) -> Option<usize>,
    ) -> Vec<Keyed> {
        let mut out: Vec<_> = items
            .iter()
            .filter_map(|&(d, p)| {
                let dev = self.devices.get(d as usize)?;
                Some(((dev.0, patch_id(p)?), (d, p)))
            })
            .collect();
        out.sort_unstable_by_key(|&(id, _)| id);
        out.dedup_by_key(|&mut (id, _)| id);
        out
    }

    /// Everything but `at`: whether this run observed exactly what `other` did.
    fn same_content(&self, other: &Self) -> bool {
        self.version == other.version
            && self.tenant == other.tenant
            && self.scope == other.scope
            && self.tracks_pending == other.tracks_pending
            && self.tracks_failed == other.tracks_failed
            && self.devices == other.devices
            && self.patches == other.patches
            && self.pending == other.pending
            && self.failed == other.failed
    }

    fn item(&self, (d, p): (u32, u32)) -> Option<ChangeItem> {
        let dev = self.devices.get(d as usize)?;
        let patch = self.patches.get(p as usize)?;
        Some(ChangeItem {
            device_id: dev.0,
            device_name: dev.1.clone(),
            patch_type: patch.patch_type.clone(),
            kb: patch.kb.clone(),
            name: patch.name.clone(),
            severity: patch.severity.clone(),
            severity_rank: patch.rank,
        })
    }
}

/// One patch on one device in a change list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeItem {
    pub device_id: i64,
    pub device_name: String,
    pub patch_type: String,
    pub kb: Option<String>,
    pub name: String,
    pub severity: String,
    #[serde(skip)]
    pub severity_rank: u8,
}

/// The diff against the previous comparable run — a compact aggregate on both
/// `QueryResult` and `QuerySummary`. Counts are exact; the lists are capped at
/// [`CHANGE_LIST_LIMIT`], worst severity first.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunChanges {
    /// `generated_at` of the run compared against. `None` means there was no
    /// previous comparable run, which every surface says in words rather than
    /// showing three zeros that read as "nothing changed".
    pub previous_at: Option<String>,
    /// Whether the status selection includes a pending status (Pending/Approved).
    /// Without one the rows hold no pending patches and new/resolved are not
    /// measured.
    pub tracks_pending: bool,
    /// Whether FAILED was selected. Without it a failed install just leaves the
    /// pending set, so it reads as resolved — the surfaces say so.
    pub tracks_failed: bool,
    /// This run is too large to snapshot, so the next run will have no baseline.
    pub too_large: bool,
    pub new_pending: usize,
    pub resolved: usize,
    pub newly_failed: usize,
    pub new_pending_items: Vec<ChangeItem>,
    pub resolved_items: Vec<ChangeItem>,
    pub newly_failed_items: Vec<ChangeItem>,
}

impl RunChanges {
    /// The headline both exports print: what was compared against, and the three
    /// counts. Stated in words when there is no baseline, because three zeros read
    /// as "nothing changed".
    pub fn headline(&self) -> String {
        match &self.previous_at {
            None => "No previous comparable run \u{2014} changes are reported from the next run \
                     of this scope."
                .to_string(),
            Some(at) => format!(
                "Since {at}: {} newly pending, {} resolved, {} newly failed.",
                self.new_pending, self.resolved, self.newly_failed
            ),
        }
    }

    /// The caveats that decide how the counts may be read. Every surface prints
    /// them; a bare "12 resolved" on a query without FAILED selected includes the
    /// installs that failed.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.too_large {
            notes.push(
                "This scope is too large to remember, so the next run has no baseline to \
                 compare against."
                    .to_string(),
            );
        }
        if !self.tracks_pending {
            notes.push(
                "New and resolved are not measured: the status selection includes neither \
                 Pending nor Approved."
                    .to_string(),
            );
        } else {
            notes.push(
                "Resolved means no longer pending \u{2014} installed, rejected, or no longer in \
                 scope."
                    .to_string(),
            );
        }
        if !self.tracks_failed {
            notes.push(
                "Failed is not selected, so an install that failed reads as resolved and \
                 newly failed is not measured."
                    .to_string(),
            );
        }
        if [self.new_pending, self.resolved, self.newly_failed]
            .iter()
            .any(|&n| n > CHANGE_LIST_LIMIT)
        {
            notes.push(format!(
                "Each list shows at most {CHANGE_LIST_LIMIT} entries, worst severity first; \
                 the counts are exact."
            ));
        }
        notes
    }

    /// The three kinds of change in the order every table lists them: the label, the
    /// exact count, and the listed items (at most [`CHANGE_LIST_LIMIT`]).
    pub fn groups(&self) -> [(&'static str, usize, &[ChangeItem]); 3] {
        [
            ("Newly pending", self.new_pending, &self.new_pending_items),
            ("Resolved", self.resolved, &self.resolved_items),
            ("Newly failed", self.newly_failed, &self.newly_failed_items),
        ]
    }

    /// Every listed change as one flat table, in new / resolved / newly-failed order.
    pub fn table_rows(&self) -> Vec<ChangeRow> {
        self.groups()
            .into_iter()
            .flat_map(|(change, _, items)| ChangeRow::of(change, items))
            .collect()
    }
}

/// One line of the exported change table.
pub struct ChangeRow {
    pub change: &'static str,
    pub item: ChangeItem,
}

impl ChangeRow {
    /// `items` as rows of one kind of change.
    pub fn of<'a>(
        change: &'static str,
        items: &'a [ChangeItem],
    ) -> impl Iterator<Item = ChangeRow> + 'a {
        items.iter().map(move |item| ChangeRow {
            change,
            item: item.clone(),
        })
    }

    /// The shared column definition the workbook's Changes sheet and the report's
    /// changes section both render.
    pub const COLUMNS: [TableColumn<ChangeRow>; 6] = [
        ("Change", |r| TableCell::text(r.change)),
        ("Device", |r| TableCell::text(&r.item.device_name)),
        ("Patch Type", |r| TableCell::text(&r.item.patch_type)),
        ("KB", |r| TableCell::opt_text(r.item.kb.as_deref())),
        ("Patch", |r| TableCell::text(&r.item.name)),
        ("Severity", |r| TableCell::text(&r.item.severity)),
    ];
}

/// Compares two snapshots. A `previous` from another tenant or scope is ignored
/// (the loader already refuses one; this keeps the pure function honest too).
///
/// * **new pending** — pending now, not pending last time;
/// * **resolved** — pending last time, neither pending nor failed now (installed,
///   rejected, or gone from scope — the rows cannot tell which);
/// * **newly failed** — failed now, not failed last time.
pub fn diff(previous: Option<&RunSnapshot>, now: &RunSnapshot) -> RunChanges {
    let mut out = RunChanges {
        tracks_pending: now.tracks_pending,
        tracks_failed: now.tracks_failed,
        too_large: now.too_large(),
        ..RunChanges::default()
    };
    let Some(prev) = previous
        .filter(|p| p.tenant == now.tenant && p.scope == now.scope && p.version == now.version)
    else {
        return out;
    };
    out.previous_at = Some(prev.at.clone());

    // Patch ids are positions in `now`'s table. A patch only `prev` lists gets an id
    // past its end — distinct per patch, so it matches nothing in `now`. Only the
    // distinct patches (thousands) are hashed, not the items (up to a million).
    let now_ix: HashMap<&str, usize> = now
        .patches
        .iter()
        .enumerate()
        .map(|(i, p)| (p.key.as_str(), i))
        .collect();
    let now_id = |p: u32| ((p as usize) < now.patches.len()).then_some(p as usize);
    let prev_id = |p: u32| {
        let patch = prev.patches.get(p as usize)?;
        Some(
            now_ix
                .get(patch.key.as_str())
                .copied()
                .unwrap_or(now.patches.len() + p as usize),
        )
    };
    let now_pending = now.identities(&now.pending, now_id);
    let now_failed = now.identities(&now.failed, now_id);
    let prev_pending = prev.identities(&prev.pending, prev_id);
    let prev_failed = prev.identities(&prev.failed, prev_id);

    (out.new_pending, out.new_pending_items) =
        capped(now, absent_from(&now_pending, &[&prev_pending]));
    (out.resolved, out.resolved_items) = capped(
        prev,
        absent_from(&prev_pending, &[&now_pending, &now_failed]),
    );
    (out.newly_failed, out.newly_failed_items) =
        capped(now, absent_from(&now_failed, &[&prev_failed]));
    out
}

/// The index pairs of `items` whose identity is in none of `others`. Every list is
/// sorted by identity ([`RunSnapshot::identities`]), so membership is a binary
/// search.
fn absent_from<'a>(
    items: &'a [Keyed],
    others: &'a [&'a [Keyed]],
) -> impl Iterator<Item = (u32, u32)> + 'a {
    items
        .iter()
        .filter(|(id, _)| {
            others
                .iter()
                .all(|o| o.binary_search_by_key(id, |&(other, _)| other).is_err())
        })
        .map(|&(_, ix)| ix)
}

/// An item as `((device id, patch id), (device index, patch index))`: its identity
/// across two snapshots, then where it sits in its own.
type Keyed = ((i64, usize), (u32, u32));

/// One change, borrowed from its snapshot, for ordering before anything is cloned.
struct Pick<'a> {
    device: &'a SnapDevice,
    patch: &'a SnapPatch,
    /// Position in the set's identity order: the tiebreak a stable full sort gave
    /// implicitly, so selecting the top entries keeps exactly the ones — in exactly
    /// the order — that sorting everything and truncating did.
    pos: usize,
    ix: (u32, u32),
}

/// Worst severity first, then device and patch name, so identical diffs list
/// identically. Returns the exact count and the first [`CHANGE_LIST_LIMIT`]
/// entries.
///
/// Orders borrowed keys and builds a [`ChangeItem`] (four `String` clones) only
/// for the listed entries: a whole-fleet first diff can be six figures of
/// changes, and all but 200 of them were cloned only to be sorted and dropped.
fn capped(snap: &RunSnapshot, picks: impl Iterator<Item = (u32, u32)>) -> (usize, Vec<ChangeItem>) {
    let mut picks: Vec<Pick<'_>> = picks
        .filter_map(|ix @ (d, p)| {
            Some((
                snap.devices.get(d as usize)?,
                snap.patches.get(p as usize)?,
                ix,
            ))
        })
        .enumerate()
        .map(|(pos, (device, patch, ix))| Pick {
            device,
            patch,
            pos,
            ix,
        })
        .collect();
    let total = picks.len();
    let order = |a: &Pick<'_>, b: &Pick<'_>| {
        b.patch
            .rank
            .cmp(&a.patch.rank)
            .then_with(|| cmp_ci(&a.device.1, &b.device.1))
            .then_with(|| cmp_ci(&a.patch.name, &b.patch.name))
            .then_with(|| a.device.0.cmp(&b.device.0))
            .then_with(|| a.pos.cmp(&b.pos))
    };
    if picks.len() > CHANGE_LIST_LIMIT {
        picks.select_nth_unstable_by(CHANGE_LIST_LIMIT, order);
        picks.truncate(CHANGE_LIST_LIMIT);
    }
    // `pos` makes the order total, so an unstable sort is deterministic here.
    picks.sort_unstable_by(order);
    let items = picks.iter().filter_map(|p| snap.item(p.ix)).collect();
    (total, items)
}

/// `run-snapshots/<hash>.json`. Hashed because the scope key is free text (search
/// needles) and file names are not; the tenant is in the hash so two tenants'
/// identical scopes are two files.
fn file_name(tenant: &str, scope: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update((tenant.len() as u64).to_le_bytes());
    hasher.update(tenant.as_bytes());
    hasher.update(scope.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}.json")
}

fn snapshot_dir() -> Option<PathBuf> {
    paths::local_subdir(SNAPSHOT_DIR).ok()
}

/// The previous comparable run for this tenant + scope, if one was stored: the one
/// this process wrote last when it is the same scope, else the file.
///
/// **Synchronous file I/O — call from `spawn_blocking`.**
pub fn load(tenant: &str, scope: &str) -> Option<Arc<RunSnapshot>> {
    LAST_SAVED
        .get(tenant, scope)
        .or_else(|| load_from(&snapshot_dir()?, tenant, scope).map(Arc::new))
}

fn load_from(dir: &Path, tenant: &str, scope: &str) -> Option<RunSnapshot> {
    let body = std::fs::read(dir.join(file_name(tenant, scope))).ok()?;
    match serde_json::from_slice::<RunSnapshot>(&body) {
        Ok(snap)
            if snap.version == SNAPSHOT_VERSION && snap.tenant == tenant && snap.scope == scope =>
        {
            Some(snap)
        }
        Ok(_) => None,
        Err(err) => {
            warn!(?err, "unreadable run snapshot; treating as no previous run");
            None
        }
    }
}

/// Replaces this scope's snapshot, prunes the directory and keeps the snapshot as
/// the next run's in-memory baseline. Never fails the caller.
///
/// Only a snapshot that reached disk is remembered: the in-memory copy stands in
/// for the file, so it must never describe a baseline the next launch cannot find.
///
/// **Synchronous file I/O — call from `spawn_blocking`.**
pub fn save(snapshot: RunSnapshot) {
    // A run that observed exactly what the stored baseline did (an auto-refresh tick
    // between patch windows) is not written: rewriting and fsyncing a file of up to
    // a million items to change only its timestamp sat on every query's reply path.
    // The baseline keeps its older `at`, which stays true — nothing changed since.
    if LAST_SAVED
        .get(&snapshot.tenant, &snapshot.scope)
        .is_some_and(|stored| stored.same_content(&snapshot))
    {
        return;
    }
    let Some(dir) = snapshot_dir() else {
        warn!("no config directory available; run snapshot dropped");
        return;
    };
    if save_to(&dir, &snapshot) {
        LAST_SAVED.remember(Arc::new(snapshot));
    }
}

/// Whether the snapshot was written.
fn save_to(dir: &Path, snapshot: &RunSnapshot) -> bool {
    if snapshot.too_large() {
        warn!("run snapshot past the item cap; not written");
        return false;
    }
    let _guard = SNAPSHOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let body = match serde_json::to_vec(snapshot) {
        Ok(b) => b,
        Err(err) => {
            warn!(?err, "could not serialize a run snapshot");
            return false;
        }
    };
    let name = file_name(&snapshot.tenant, &snapshot.scope);
    let path = dir.join(&name);
    // Owner-only: device names and the operator's unpatched backlog.
    let written =
        std::fs::create_dir_all(dir).and_then(|()| crate::paths::write_atomic(&path, &body, true));
    if let Err(err) = written {
        warn!(?err, "could not write the run snapshot");
        return false;
    }
    prune(dir, &path);
    true
}

/// Evicts the least recently written snapshots past [`MAX_SNAPSHOTS`] or
/// [`MAX_TOTAL_BYTES`]. `keep` (the file just written) always survives.
fn prune(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    // Newest first, the one just written ahead of everything (a coarse mtime can
    // tie it with an older file).
    files.sort_by(|a, b| (b.2 == keep).cmp(&(a.2 == keep)).then(b.0.cmp(&a.0)));
    let mut bytes = 0u64;
    for (i, (_, len, path)) in files.iter().enumerate() {
        bytes += len;
        if i > 0
            && (i >= MAX_SNAPSHOTS || bytes > MAX_TOTAL_BYTES)
            && let Err(err) = std::fs::remove_file(path)
        {
            warn!(?err, "could not evict a run snapshot");
        }
    }
}

#[cfg(test)]
mod tests;
