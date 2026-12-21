//! When this app first saw each pending patch on each device — its own record of
//! "first seen", kept because NinjaOne's may not be one.
//!
//! A pending record's first-seen time is its detection time, and the only detection time
//! NinjaOne gives is `timestamp`, which the spec describes as
//! "Date/Time when data was collected/updated". If a rescan refreshes it, every
//! pending patch looks a day old and nothing is ever past SLA unless a release date
//! says otherwise (the SLA clock is the earlier of the two,
//! [`PatchRecord::sla_basis`](crate::rows::PatchRecord::sla_basis)). Rather than bet the
//! headline figure on which it is, this module remembers, per tenant, the fetch at
//! which each pending `(device, patch)` first appeared in the current feed, and the
//! rollups age a record from the **earlier** of the two
//! ([`PatchRecord::observed`](crate::rows::PatchRecord::observed)). When NinjaOne's
//! time is the older one nothing changes; when it is not, this record is. The result
//! says how many records it dated, which is how an operator finds out which kind of
//! time NinjaOne sends.
//!
//! One file per tenant under `first-seen/`, per patch family, rebuilt from the
//! feed each time a newer fetch of that family wins the result cache — the whole
//! fleet's, or one scope's, which then only speaks for the devices it lists
//! ([`FeedObservation`]).
//! Best-effort throughout, like `changes`: a failed write costs the next run some
//! history, never the operator their fleet. But the file is the only record there is —
//! losing it restarts every age — so one that cannot be read or used is never written
//! over ([`load_from`]).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::changes::write_patch_key;
use crate::model::{Device, Patch};
use crate::paths;
use crate::rows::is_pending;

const LEDGER_DIR: &str = "first-seen";

/// Bumped when the on-disk shape changes; a file of another version is moved aside.
const LEDGER_VERSION: u32 = 1;

/// Entries one family keeps. A whole-fleet third-party feed runs to six figures of
/// pending records; past this the newest observations are dropped, because the
/// oldest are the ones that carry the SLA signal.
const MAX_ENTRIES_PER_FAMILY: usize = 1_000_000;

/// Tenants remembered at once, and the byte budget for their files. The newest file is
/// always kept, even alone over budget. Files moved aside are held to the same two
/// limits on their own, so neither kind can evict the other.
const MAX_LEDGERS: usize = 8;
const MAX_TOTAL_BYTES: u64 = 128 * 1024 * 1024;

/// Serializes every commit (load-latest, rebuild, write, publish) in this process,
/// so two overlapping queries cannot each rebuild from the same base and have the
/// later write lose the earlier one's observations. A load from disk takes it too: it
/// may move the file aside, which must not hit one a commit has just written.
static COMMIT_LOCK: Mutex<()> = Mutex::new(());

/// The ledger this process last loaded or committed — the next query's base, so a
/// refresh cadence never re-reads and re-parses the file. One tenant at a time; a
/// read is checked against the tenant, so a tenant switch needs no hook here.
static SLOT: Slot = Mutex::new(None);

type Slot = Mutex<Option<Arc<TenantLedger>>>;

/// A patch family, as the row join labels it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Os,
    Software,
}

impl Family {
    fn type_label(self) -> &'static str {
        match self {
            Self::Os => "OS",
            Self::Software => "SOFTWARE",
        }
    }
}

/// One family's record: when each pending `(device, patch)` was first seen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FamilyLedger {
    /// Unix seconds this family was first recorded — "kept since".
    since: i64,
    /// Fetch instant (Unix seconds) of the feed last merged in. A feed no newer is
    /// never merged, so an older run can never roll this back.
    merged_at: i64,
    /// Distinct patch keys (`changes::write_patch_key`), stored once each.
    keys: Vec<Arc<str>>,
    index: HashMap<Arc<str>, u32>,
    /// `(device id, key index)` → first observed, Unix seconds.
    entries: HashMap<(i64, u32), i64>,
}

impl FamilyLedger {
    fn get(&self, device_id: i64, key: &str) -> Option<i64> {
        let ix = *self.index.get(key)?;
        self.entries.get(&(device_id, ix)).copied()
    }

    fn intern(&mut self, key: &str) -> u32 {
        if let Some(&ix) = self.index.get(key) {
            return ix;
        }
        let shared: Arc<str> = Arc::from(key);
        let ix = self.keys.len() as u32;
        self.keys.push(Arc::clone(&shared));
        self.index.insert(shared, ix);
        ix
    }
}

/// Everything this app has recorded for one tenant.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TenantLedger {
    tenant: String,
    os: Option<Arc<FamilyLedger>>,
    sw: Option<Arc<FamilyLedger>>,
}

impl TenantLedger {
    /// A tenant with nothing recorded yet.
    pub fn empty(tenant: &str) -> Self {
        Self {
            tenant: tenant.to_string(),
            ..Self::default()
        }
    }

    fn family(&self, family: Family) -> Option<&FamilyLedger> {
        match family {
            Family::Os => self.os.as_deref(),
            Family::Software => self.sw.as_deref(),
        }
    }

    /// A lookup for one family's records, holding the two buffers each key is built
    /// in so a six-figure feed costs no allocation per record.
    pub fn resolver(&self, family: Family) -> Resolver<'_> {
        Resolver {
            section: self.family(family),
            family,
            name: String::new(),
            key: String::new(),
        }
    }

    /// When this tenant's record of the given families began: the later of their
    /// `since`, since a figure over both is only as long-tracked as the newer one. A
    /// family with no record yet starts at `fallback` (this run's fetch). `None`
    /// when neither family is included.
    pub fn tracking_since(
        &self,
        families: [(Family, bool); 2],
        fallback: Timestamp,
    ) -> Option<Timestamp> {
        families
            .into_iter()
            .filter(|(_, included)| *included)
            .map(|(f, _)| {
                self.family(f)
                    .and_then(|l| Timestamp::from_second(l.since).ok())
                    .unwrap_or(fallback)
            })
            .max()
    }
}

#[cfg(test)]
impl TenantLedger {
    /// A ledger whose OS family recorded every pending record in `feed` at `at` —
    /// what a first query at `at` over that feed would have committed.
    pub fn recorded(tenant: &str, feed: &[Patch], at: Timestamp) -> Self {
        let os = rebuild(
            None,
            feed,
            Family::Os,
            at.as_second(),
            &HashSet::new(),
            false,
        )
        .map(|r| Arc::new(r.section));
        Self {
            tenant: tenant.to_string(),
            os,
            sw: None,
        }
    }
}

/// Looks up when this app first saw a record, for [`PatchRecord::observed`](crate::rows::PatchRecord::observed).
pub struct Resolver<'l> {
    section: Option<&'l FamilyLedger>,
    family: Family,
    name: String,
    key: String,
}

impl Resolver<'_> {
    /// When this app first saw `p` pending on its device, if it has.
    pub fn first_observed(&mut self, p: &Patch) -> Option<Timestamp> {
        let section = self.section?;
        let device_id = p.device_id?;
        key_into(&mut self.key, &mut self.name, self.family, p);
        section
            .get(device_id, &self.key)
            .and_then(|t| Timestamp::from_second(t).ok())
    }
}

/// `p`'s patch key, through the same writer the changes diff uses, from the same
/// display name its row would carry.
fn key_into(key: &mut String, name: &mut String, family: Family, p: &Patch) {
    p.write_display_name(name);
    write_patch_key(
        key,
        family.type_label(),
        p.kb_number.as_deref(),
        name,
        p.product_identifier.as_deref(),
    );
}

/// What one query fetched that the ledger is rebuilt from: the whole-fleet device
/// inventory and each family's feed with its own fetch instant.
pub struct Observation {
    pub devices: Arc<Vec<Device>>,
    pub os: Option<FeedObservation>,
    pub sw: Option<FeedObservation>,
}

/// One family's feed as a query fetched it.
///
/// A whole-fleet feed sees every device's records, so a record missing from it is
/// no longer pending and its entry goes. A `scoped` feed — fetched for the query's
/// organization/location/role scope only (`AppState::fleet_current_patches`) — says
/// that only about the devices it lists: a device absent from it may simply be out
/// of its scope, and pruning that device's entries would restart the age of every
/// patch pending on it. So a scoped feed stamps and prunes the devices it names and
/// leaves every other entry exactly as it was ([`rebuild`]).
pub struct FeedObservation {
    pub patches: Arc<Vec<Patch>>,
    pub at: Timestamp,
    pub scoped: bool,
}

/// The base a query ages its records against: the ledger this process holds for
/// `tenant`, else its file, else an empty one.
///
/// **Synchronous file I/O — call from a blocking thread.**
pub fn base(tenant: &str) -> Arc<TenantLedger> {
    if let Some(held) = held(&SLOT, tenant) {
        return held;
    }
    let _guard = COMMIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    base_in(ledger_dir().as_deref(), &SLOT, tenant, Timestamp::now())
}

/// [`base`] over an explicit directory and slot. A ledger that could not be loaded is
/// answered with an empty one that is not held, so the next load tries the file again.
fn base_in(dir: Option<&Path>, slot: &Slot, tenant: &str, now: Timestamp) -> Arc<TenantLedger> {
    // A commit that landed while this waited for the lock is newer than the file.
    if let Some(held) = held(slot, tenant) {
        return held;
    }
    match dir.and_then(|dir| load_from(dir, tenant, now)) {
        Some(loaded) => {
            let loaded = Arc::new(loaded);
            hold(slot, Arc::clone(&loaded));
            loaded
        }
        None => Arc::new(TenantLedger::empty(tenant)),
    }
}

fn held(slot: &Slot, tenant: &str) -> Option<Arc<TenantLedger>> {
    slot.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|l| l.tenant == tenant)
        .cloned()
}

fn hold(slot: &Slot, ledger: Arc<TenantLedger>) {
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(ledger);
}

/// Merges one query's observation into the tenant's ledger, writes it if what it
/// records changed, and holds it as the next base. Never fails the caller.
///
/// Called only once the query's result has won the cache — a superseded run's feed
/// is no newer than the winner's, and the `merged_at` check would skip it anyway.
///
/// **Synchronous file I/O — call from a blocking thread.**
pub fn commit(tenant: &str, obs: Observation) {
    let _guard = COMMIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    commit_in(
        ledger_dir().as_deref(),
        &SLOT,
        tenant,
        obs,
        Timestamp::now(),
    );
}

/// [`commit`] over an explicit directory and slot.
fn commit_in(dir: Option<&Path>, slot: &Slot, tenant: &str, obs: Observation, now: Timestamp) {
    let Some(dir) = dir else {
        warn!("no local data directory available; first-seen ledger not saved");
        return;
    };
    // Nothing held means the file has not been read, or could not be. It is tried again
    // here: written over unread, it would lose every age it records.
    let Some(latest) = held(slot, tenant).or_else(|| load_from(dir, tenant, now).map(Arc::new))
    else {
        return;
    };
    let offline: HashSet<i64> = obs
        .devices
        .iter()
        .filter(|d| d.is_offline())
        .map(|d| d.id)
        .collect();
    let mut next = (*latest).clone();
    let mut rebuilt_any = false;
    let mut changed = false;
    for (family, feed, section) in [
        (Family::Os, &obs.os, &mut next.os),
        (Family::Software, &obs.sw, &mut next.sw),
    ] {
        let Some(feed) = feed else {
            continue;
        };
        if let Some(r) = rebuild(
            section.as_deref(),
            &feed.patches,
            family,
            feed.at.as_second(),
            &offline,
            feed.scoped,
        ) {
            rebuilt_any = true;
            changed |= r.membership_changed;
            *section = Some(Arc::new(r.section));
        }
    }
    if !rebuilt_any {
        return;
    }
    if changed && !save_to(dir, &next) {
        // Memory keeps mirroring disk: the next base must be one the next launch
        // can also find.
        return;
    }
    // Only `merged_at` moved when nothing changed: re-merging the same feed after a
    // restart is a no-op, so memory may run ahead of the file there.
    hold(slot, Arc::new(next));
}

/// A rebuilt family and whether its recorded `(device, patch)` set changed.
struct Rebuilt {
    section: FamilyLedger,
    membership_changed: bool,
}

/// One family rebuilt from its feed fetched at `at`: every pending record keeps the
/// first observation it already had, or is stamped `at`; a record no longer pending
/// is dropped, unless its device is offline — an offline device's absence from the
/// feed proves nothing, the same reasoning that keeps it out of the rollups. `None`
/// when there is nothing to merge: the feed is no newer than the last one merged, or
/// it holds no pending record while the ledger holds some (a successful empty page
/// must not wipe the history).
///
/// A `scoped` feed proves nothing about a device it does not list either, for
/// another reason: it only asked about its scope ([`FeedObservation`]). The entries
/// of every device with no row in it are kept as they were. A device that does have
/// a row is listed in full — `df` narrows devices, never a device's patches — so it
/// is rebuilt like any other. An entry kept this way for a device that is simply
/// fully patched goes the next time that device shows up in any feed, or at the next
/// whole-fleet merge.
fn rebuild(
    prev: Option<&FamilyLedger>,
    feed: &[Patch],
    family: Family,
    at: i64,
    offline: &HashSet<i64>,
    scoped: bool,
) -> Option<Rebuilt> {
    if prev.is_some_and(|p| at <= p.merged_at) {
        return None;
    }
    let mut next = FamilyLedger {
        since: prev.map_or(at, |p| p.since),
        merged_at: at,
        ..FamilyLedger::default()
    };
    let (mut name, mut key) = (String::new(), String::new());
    let mut added = 0usize;
    let mut any_pending = false;
    // Only a scoped feed needs to know which devices it listed.
    let mut listed: HashSet<i64> = HashSet::new();
    for p in feed {
        let Some(device_id) = p.device_id else {
            continue;
        };
        if scoped {
            listed.insert(device_id);
        }
        if !is_pending(p.status.as_deref()) {
            continue;
        }
        any_pending = true;
        key_into(&mut key, &mut name, family, p);
        let first = match prev.and_then(|l| l.get(device_id, &key)) {
            Some(t) => t,
            None => {
                added += 1;
                at
            }
        };
        let ix = next.intern(&key);
        next.entries
            .entry((device_id, ix))
            .and_modify(|t| *t = (*t).min(first))
            .or_insert(first);
    }
    let prev_len = prev.map_or(0, |l| l.entries.len());
    if !any_pending && prev_len > 0 {
        return None;
    }
    if let Some(prev) = prev {
        for (&(device_id, ix), &first) in &prev.entries {
            let unproven = offline.contains(&device_id) || (scoped && !listed.contains(&device_id));
            if !unproven {
                continue;
            }
            let ix = next.intern(&prev.keys[ix as usize]);
            next.entries.entry((device_id, ix)).or_insert(first);
        }
    }
    if next.entries.len() > MAX_ENTRIES_PER_FAMILY {
        warn!(
            entries = next.entries.len(),
            "first-seen ledger past its cap; keeping the oldest observations"
        );
        let mut all: Vec<((i64, u32), i64)> = next.entries.drain().collect();
        all.sort_unstable_by_key(|&(id, first)| (first, id));
        all.truncate(MAX_ENTRIES_PER_FAMILY);
        next.entries = all.into_iter().collect();
    }
    let membership_changed = prev.is_none() || added > 0 || next.entries.len() != prev_len;
    Some(Rebuilt {
        section: next,
        membership_changed,
    })
}

/// The on-disk form: keys once each, entries as index triples.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LedgerFile {
    version: u32,
    /// Instance + client id. Checked on load, so a copied file or a hash collision
    /// can never date one tenant's patches from another's.
    tenant: String,
    os: Option<FamilyFile>,
    sw: Option<FamilyFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FamilyFile {
    since: i64,
    merged_at: i64,
    keys: Vec<String>,
    entries: Vec<(i64, u32, i64)>,
}

impl FamilyFile {
    fn from_ledger(l: &FamilyLedger) -> Self {
        // Only keys still referenced, renumbered, so the file never accumulates the
        // keys of patches long since installed.
        let mut keys = Vec::new();
        let mut remap: HashMap<u32, u32> = HashMap::new();
        let mut entries: Vec<(i64, u32, i64)> = l
            .entries
            .iter()
            .map(|(&(device_id, ix), &first)| {
                let new_ix = *remap.entry(ix).or_insert_with(|| {
                    keys.push(l.keys[ix as usize].to_string());
                    (keys.len() - 1) as u32
                });
                (device_id, new_ix, first)
            })
            .collect();
        entries.sort_unstable();
        Self {
            since: l.since,
            merged_at: l.merged_at,
            keys,
            entries,
        }
    }

    fn into_ledger(self) -> Option<FamilyLedger> {
        let mut l = FamilyLedger {
            since: self.since,
            merged_at: self.merged_at,
            ..FamilyLedger::default()
        };
        for key in &self.keys {
            l.intern(key);
        }
        for (device_id, ix, first) in self.entries {
            // A malformed index means a damaged file; read it as no record rather
            // than misdate anything.
            if ix as usize >= l.keys.len() {
                return None;
            }
            l.entries.insert((device_id, ix), first);
        }
        Some(l)
    }
}

fn file_name(tenant: &str) -> String {
    let digest = Sha256::digest(tenant.as_bytes());
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}.json")
}

fn ledger_dir() -> Option<PathBuf> {
    paths::local_subdir(LEDGER_DIR).ok()
}

/// The tenant's recorded ledger, or an empty one to start from; `None` when its file
/// is there and must not be written over.
///
/// No file is a first run. One that cannot be *read* (locked, permission denied) may be
/// perfectly good, so it stays where it is. One that reads but cannot be used — not
/// ours to parse, damaged, another version's, or another tenant's (a copied file, or a
/// hash collision) — is moved aside, so it survives for repair and a new one can start;
/// if the move fails it too stays, unwritten.
fn load_from(dir: &Path, tenant: &str, now: Timestamp) -> Option<TenantLedger> {
    let path = dir.join(file_name(tenant));
    let body = match std::fs::read(&path) {
        Ok(body) => body,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Some(TenantLedger::empty(tenant));
        }
        Err(err) => {
            warn!(
                ?err,
                path = %path.display(),
                "could not read the first-seen ledger; it is left as it is, and first-seen \
                 dates are not recorded until it can be read"
            );
            return None;
        }
    };
    let problem = match parse(&body, tenant) {
        Ok(ledger) => return Some(ledger),
        Err(problem) => problem,
    };
    let aside = paths::quarantine_path(&path, now);
    match std::fs::rename(&path, &aside) {
        Ok(()) => {
            warn!(
                problem,
                path = %path.display(),
                moved_to = %aside.display(),
                "the first-seen ledger could not be used; it was moved aside and a new one starts"
            );
            Some(TenantLedger::empty(tenant))
        }
        Err(err) => {
            warn!(
                problem,
                ?err,
                path = %path.display(),
                "the first-seen ledger could not be used and could not be moved aside; it is \
                 left as it is, and first-seen dates are not recorded"
            );
            None
        }
    }
}

/// A ledger file's contents, or why they cannot be used — in fixed words, since a parse
/// error can quote the file and the file names devices' patches.
fn parse(body: &[u8], tenant: &str) -> Result<TenantLedger, &'static str> {
    let file: LedgerFile = serde_json::from_slice(body).map_err(|_| "it does not parse")?;
    if file.version != LEDGER_VERSION {
        return Err("it is of another version");
    }
    if file.tenant != tenant {
        return Err("it belongs to another tenant");
    }
    let section = |f: Option<FamilyFile>| match f {
        None => Ok(None),
        Some(f) => f
            .into_ledger()
            .map(|l| Some(Arc::new(l)))
            .ok_or("it is damaged"),
    };
    Ok(TenantLedger {
        os: section(file.os)?,
        sw: section(file.sw)?,
        tenant: file.tenant,
    })
}

/// Whether the ledger was written. Atomic (temp + rename) and owner-only, like the
/// run snapshots: it names every device's unpatched backlog.
fn save_to(dir: &Path, ledger: &TenantLedger) -> bool {
    let file = LedgerFile {
        version: LEDGER_VERSION,
        tenant: ledger.tenant.clone(),
        os: ledger.os.as_deref().map(FamilyFile::from_ledger),
        sw: ledger.sw.as_deref().map(FamilyFile::from_ledger),
    };
    let body = match serde_json::to_vec(&file) {
        Ok(b) => b,
        Err(err) => {
            warn!(?err, "could not serialize the first-seen ledger");
            return false;
        }
    };
    let name = file_name(&ledger.tenant);
    let path = dir.join(&name);
    let written =
        std::fs::create_dir_all(dir).and_then(|()| crate::paths::write_atomic(&path, &body, true));
    if let Err(err) = written {
        warn!(?err, "could not write the first-seen ledger");
        return false;
    }
    prune(dir, &path);
    true
}

/// Evicts the least recently written tenants, and the files moved aside longest ago,
/// each past [`MAX_LEDGERS`] or [`MAX_TOTAL_BYTES`], always keeping the ledger just
/// written and the newest file moved aside.
fn prune(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut ledgers = Vec::new();
    let mut aside = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.extension().is_some_and(|x| x == "json") {
            if let Ok(modified) = meta.modified() {
                ledgers.push((path == keep, modified, meta.len(), path));
            }
        } else if let Some((_, stamp)) = name.split_once(paths::QUARANTINE_MARK) {
            // By the stamp: a move keeps the file's own, older, modified time.
            aside.push((stamp.to_string(), meta.len(), path));
        }
    }
    ledgers.sort_by_key(|&(just_written, modified, ..)| Reverse((just_written, modified)));
    aside.sort_by(|a, b| b.0.cmp(&a.0));
    evict(ledgers.into_iter().map(|(_, _, len, path)| (len, path)));
    evict(aside.into_iter().map(|(_, len, path)| (len, path)));
}

/// Deletes what of `files`, in the order to keep them, is past the limits; never the
/// first.
fn evict(files: impl Iterator<Item = (u64, PathBuf)>) {
    let mut bytes = 0u64;
    for (i, (len, path)) in files.enumerate() {
        bytes += len;
        if i > 0
            && (i >= MAX_LEDGERS || bytes > MAX_TOTAL_BYTES)
            && let Err(err) = std::fs::remove_file(&path)
        {
            warn!(?err, "could not evict a first-seen ledger");
        }
    }
}

#[cfg(test)]
mod tests;
