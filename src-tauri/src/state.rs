use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use jiff::Timestamp;
use tracing::warn;

use crate::actions::JobReport;
use crate::api::patches::SlicePlan;
use crate::api::{NinjaApiClient, ProgressFn};
use crate::auth::AuthState;
use crate::filter::IdentityScope;
use crate::first_seen::Family;
#[cfg(test)]
use crate::model::PatchRow;
use crate::model::{Device, DeviceGroup, Location, Organization, Patch, Role, apply_health};
#[cfg(test)]
use crate::rows::sort_order;
use crate::rows::{GroupBy, PatchGroup, QueryResult, RowSort};
use crate::settings::Settings;

mod cache;
mod dispatching;
mod jobs;
mod stamp;

use cache::{Fetched, TenantCache};
use dispatching::DispatchRegistry;
pub use dispatching::{BatchTakeover, DispatchTracker, NOT_SENT_APP_CLOSED, RegisteredBatch};
pub use jobs::JobSession;
use jobs::PendingConfirm;

/// How long cached org/location/role lookups stay fresh before a query refetches
/// them. They change rarely, so this spares repeat queries and every auto-refresh
/// tick from three extra round trips.
const LOOKUP_TTL: Duration = Duration::from_secs(300);

/// How long the whole-fleet device inventory stays fresh. Devices change rarely
/// (membership shifts over days, not minutes), so even a patching-operation
/// auto-refresh reuses the cached inventory instead of re-pulling thousands of
/// detailed devices each tick — only the live patch state is refetched.
const DEVICE_TTL: Duration = Duration::from_secs(15 * 60);

/// How much longer the inventory waits for the device-health feed once its own
/// pages are in. Every query waits on the inventory, and the feed supplies only the
/// reboot reasons and vulnerability counts, so a slow one used to hold back every row.
const HEALTH_GRACE: Duration = Duration::from_secs(15);

/// How long whole-fleet current patches stay fresh for a *non-forced* run (a
/// re-filter / Run query). A bound, not the freshness control: an auto-refresh tick
/// or the manual refresh forces a refetch regardless (see `fleet_current_patches`),
/// so this only caps staleness when the user is rapidly re-filtering without asking
/// for fresh data.
const CURRENT_PATCHES_TTL: Duration = Duration::from_secs(120);

/// Floor on how often a *forced* refetch may actually hit the API.
///
/// `force` exists so an auto-refresh tick or the manual ↻ can pull fresh patch
/// state mid-patching, which means it bypasses [`CURRENT_PATCHES_TTL`] — but
/// unbounded it makes the whole cache decorative on the one path that runs
/// unattended for hours. Re-paging two whole-fleet reporting feeds costs dozens
/// of sequential round trips, so a force arriving within this window is served
/// from cache instead. Enforced backend-side on purpose: the frontend cadence is
/// a hint, and a stale or buggy one must not be able to hammer the API.
const FORCE_MIN_INTERVAL: Duration = Duration::from_secs(60);

/// Identifies the tenant a cache entry belongs to. Every whole-fleet/result cache
/// stamps its entries with this and re-checks it at *read* time, so switching the
/// instance or client id invalidates them structurally — a caller that forgets to
/// `clear_*` after a tenant switch can't serve or export the prior tenant's data
/// (the read misses instead).
#[derive(Clone, PartialEq, Eq)]
struct TenantKey {
    instance_base_url: String,
    client_id: Option<String>,
}

/// Returned when the result-cache lock was poisoned by a panic while held, so a
/// caller can report it instead of silently serving an empty read.
#[derive(Debug)]
pub struct CachePoisoned;

/// Why a [`QueryToken`] redemption did or didn't reach the result cache.
///
/// The three failure arms are deliberately distinct rather than one `false`,
/// because the caller must treat them differently. Supersession is invisible to
/// the operator and the frontend already drops the response itself (it applies
/// only its own newest `query_seq`), so the summary may still be returned. Tenant
/// drift has no such frontend guard — `query_seq` counts runs the frontend
/// *starts*, and switching instance never bumps it — so returning the summary
/// would paint the previous tenant's rows over the new tenant's empty cache, with
/// paging and export reading the miss. Poisoning is the same shape: the rows would
/// be on screen while every path that re-reads them fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOutcome {
    /// Cached, and authoritative for this tenant.
    Stored,
    /// A newer query started while this one was in flight.
    Superseded,
    /// The operator switched instance/client id while this query was in flight.
    TenantChanged,
    /// The session was cleared (sign-out, sign-in or re-authorization) while this
    /// query was in flight. The tenant is unchanged, so `TenantChanged` cannot see
    /// it — but the rows belong to the operator who just left and must not be stored.
    SessionCleared,
    /// The cache lock was poisoned by a panic while held.
    Poisoned,
}

/// Opaque claim on a query run, issued by [`AppState::begin_query`] and redeemed by
/// [`AppState::store_last_result_if_current`]. Carries the generation that orders
/// overlapping queries and the tenant the run started under, so neither can be
/// re-derived (or forged) at write time.
pub struct QueryToken {
    generation: u64,
    tenant: TenantKey,
    /// The result-cache epoch at the moment the query started. A sign-out bumps it,
    /// so a query that began before the clear cannot store after it.
    result_epoch: u64,
}

impl TenantKey {
    /// The tenant spelled for on-disk state keyed per tenant: `changes` snapshots,
    /// the first-seen ledger, the run history's stamp.
    fn label(&self) -> String {
        format!(
            "{}\n{}",
            self.instance_base_url,
            self.client_id.as_deref().unwrap_or_default()
        )
    }
}

impl QueryToken {
    /// The tenant this run started under, as [`TenantKey::label`] spells it. From the
    /// token rather than the settings for the same reason the cache stamp is: the
    /// tenant can change while a fetch is in flight.
    pub fn tenant_label(&self) -> String {
        self.tenant.label()
    }
}

/// The cached query result plus a memo of the grouping most recently asked for.
///
/// `group_page` rebuilt the entire grouping — a HashMap accumulation plus a sort
/// over every row — on *every* paging request, so clicking through a grouped view
/// re-grouped the whole fleet per click, under the same lock the export takes. The
/// memo lives inside the slot rather than beside it deliberately: it is derived from
/// exactly these rows, so replacing or clearing the result drops it in the same
/// operation and no second staleness protocol exists to get wrong.
struct CachedResult {
    tenant: TenantKey,
    /// Behind an `Arc` so a reader can take a *handle* under the lock and do its work
    /// after releasing it. Export and the HTML report used to `clone()` the whole
    /// result — every row, every `Arc<str>` field refcounted — while holding this
    /// mutex, which is the same mutex all three paging commands take. On a six-figure
    /// fleet that blocked the table for the length of a full deep copy, and then the
    /// copy was thrown away.
    result: Arc<QueryResult>,
    groups: Option<(GroupBy, Arc<Vec<PatchGroup>>)>,
    /// The row order most recently asked for, memoized for exactly the same reason
    /// `groups` is: `page_rows` re-sorted the entire cached row set on every paging
    /// request, so clicking through a sorted view of a large fleet paid a full
    /// `O(n log n)` string-comparison sweep per click — under this lock, which the
    /// export takes too. Kept inside the slot so replacing or clearing the result
    /// drops it in the same operation.
    sorted: Option<(RowSort, Arc<Vec<u32>>)>,
}

/// What [`AppState::sort_memo`] / [`AppState::group_memo`] hand back: a handle on
/// the cached result, and the memo for the requested view when one is already built.
pub struct Memo<T> {
    pub result: Arc<QueryResult>,
    pub memo: Option<Arc<T>>,
}

/// The reference lists, cached as one value.
///
/// One `TenantCache` entry rather than three, because they are fetched together and
/// are only ever meaningful together — a row labelled with this tenant's orgs and
/// the previous tenant's locations would be worse than no labels at all.
///
/// Handed out whole, behind the cache's own `Arc`, so a caller borrows the list it
/// wants instead of receiving a copy of all three.
pub struct LookupSet {
    pub orgs: Vec<Organization>,
    pub locations: Vec<Location>,
    pub roles: Vec<Role>,
    pub device_groups: Vec<DeviceGroup>,
    /// Why `locations` is empty, when their fetch failed. Rows then go without location
    /// names; the location picker must not offer the empty list as the tenant's.
    pub locations_error: Option<String>,
    /// The same for `device_groups`, except a 403: a token that may not list groups is
    /// a tenant without that picker, not a failure to report on every sign-in.
    pub device_groups_error: Option<String>,
}

/// The two current-patch families live in separate `TenantCache` slots rather than
/// one, because they are wildly asymmetric — a whole-fleet third-party feed runs to
/// six figures and is usually the largest single fetch in a query — and `PatchType`
/// lets the operator ask for only one. Cached as a pair, an OS-only query still paged
/// the entire software feed and then discarded it, which also made that feed the
/// critical path: an OS-only query took about as long as an ALL query. Split, each
/// family is fetched only when the requested `PatchType` includes it, and a later
/// widening to ALL reuses whatever is already warm.
///
/// The TTL a family is served under depends on the caller: a re-filter accepts
/// [`CURRENT_PATCHES_TTL`], a forced refresh drops to [`FORCE_MIN_INTERVAL`] so a
/// fast auto-refresh cadence cannot become a refetch loop. That is why
/// [`TenantCache::get_or_fetch`] takes the TTL per call rather than holding one.
fn current_patches_ttl(force: bool) -> Duration {
    if force {
        FORCE_MIN_INTERVAL
    } else {
        CURRENT_PATCHES_TTL
    }
}

/// Whole-fleet current patches handed to a query: both families behind `Arc` (a
/// cache hit is a refcount bump) plus the wall-clock fetch time for the UI's
/// "patch data as of …" label.
#[derive(Clone)]
pub struct CurrentPatches {
    pub os: Arc<Vec<Patch>>,
    pub sw: Arc<Vec<Patch>>,
    /// The older of the fetched families' times — how fresh the data is as a whole.
    pub fetched_at: Timestamp,
    /// Each family's own fetch time, `None` for a family not fetched. The
    /// first-seen ledger stamps a family's new records at its own fetch: the
    /// combined `fetched_at` is the older family's, which would date a freshly
    /// fetched OS feed by a third-party feed still cached from earlier.
    pub os_fetched_at: Option<Timestamp>,
    pub sw_fetched_at: Option<Timestamp>,
    /// Whether each family was fetched for the query's identity scope only
    /// ([`ScopedPatches`]) rather than for the whole fleet. The rows are scoped
    /// client-side either way; what this changes is what their *absence* means, so
    /// the first-seen ledger must not prune by a scoped feed what it never asked for.
    pub os_scoped: bool,
    pub sw_scoped: bool,
}

/// One family's current patches for one identity scope: what a scoped query fetches
/// when no fresh whole-fleet copy is in hand.
///
/// The whole-fleet prefetch makes a re-filter free, but it also made every query
/// pay for the fleet: one organization's pending patches cost a page-through of
/// every organization's, on a cold start and again on every auto-refresh tick.
/// A scoped copy is keyed by its scope, so only that scope is ever served from it.
pub struct ScopedPatches {
    pub scope: IdentityScope,
    pub rows: Arc<Vec<Patch>>,
}

/// One family resolved for a query: its rows, when they were fetched, and whether
/// they are the query's scope only.
struct FamilyHit {
    rows: Arc<Vec<Patch>>,
    at: Timestamp,
    scoped: bool,
}

/// What [`AppState::write_settings`] hands back once the write is on disk.
pub struct SettingsWrite<'a, R> {
    /// What the edit returned.
    pub out: R,
    /// The settings now on disk and published in memory.
    pub settings: Settings,
    /// The writer lock, still held: drop it once any follow-up effects have landed.
    pub writer: tokio::sync::MutexGuard<'a, ()>,
}

/// Orders what a stored query writes behind it — its run snapshot and its
/// first-seen observations — against the next query's reads of them, without making
/// the query that wrote them wait.
///
/// Those writes used to be awaited before `query_patches` returned, because a query
/// started straight after (an auto-refresh tick, a quick re-run) could otherwise
/// load its baseline before the save landed and diff against the run *before* the
/// last one; the ledger has the same race. That put a serialize, an atomic write
/// and a sync of two whole-result files between the fetch finishing and the rows
/// reaching the screen. The ordering is kept by moving the wait to the reader: a
/// write holds the gate until it lands, and a reader waits for the gate first. A
/// `tokio` mutex, which is fair, so writes land in the order they were queued.
#[derive(Clone, Default)]
pub struct PersistGate(Arc<tokio::sync::Mutex<()>>);

impl PersistGate {
    /// Resolves once every write queued so far has landed. Call before reading
    /// what a query persists.
    pub async fn settled(&self) {
        drop(self.0.lock().await);
    }

    /// Runs `writes` on the blocking pool, together, behind every write queued
    /// before them, and returns as soon as they hold their place — not once they
    /// have run. A write that panics is logged and does not hold up the rest.
    pub async fn queue(&self, writes: Vec<Box<dyn FnOnce() + Send>>) {
        let place = Arc::clone(&self.0).lock_owned().await;
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let mut running = tokio::task::JoinSet::new();
            for write in writes {
                running.spawn_blocking(write);
            }
            while let Some(done) = running.join_next().await {
                if let Err(err) = done {
                    warn!(?err, "a query's persisted state was not saved");
                }
            }
            tracing::info!(
                persist_ms = started.elapsed().as_millis(),
                "query persisted"
            );
            drop(place);
        });
    }
}

/// Process-wide application state injected into every Tauri command.
pub struct AppState {
    pub auth: AuthState,
    pub api: NinjaApiClient,
    /// Locked only for brief read/clone/replace — never held across `.await`.
    pub settings: Mutex<Settings>,
    /// Serializes the *writers* of `settings` across their disk write. A save is a
    /// read-modify-write whose write is file (and keyring) I/O, so it cannot run
    /// under `settings` — that would block every reader, on whatever thread, for the
    /// duration. Held across `.await` (it is a `tokio` mutex, for exactly that),
    /// so two saves cannot interleave and lose one's change. Readers never take it.
    /// Private: the only path to it is [`Self::write_settings`].
    settings_write: tokio::sync::Mutex<()>,
    /// Last query result, stamped with the tenant it belongs to and cached so export
    /// and row paging read it without the frontend round-tripping all rows over IPC.
    /// Private on purpose: all access goes through `store_last_result` /
    /// `with_current_result`, which enforce the tenant check — a tenant switch reads
    /// as a miss, so a forgotten clear can't serve the previous tenant's rows.
    last_result: Mutex<Option<CachedResult>>,
    /// Near-static lookups (orgs/locations/roles) cached with a short TTL.
    lookups_cache: TenantCache<LookupSet>,
    /// Whole-fleet device inventory cached with a long TTL ([`DEVICE_TTL`]).
    fleet_devices_cache: TenantCache<Vec<Device>>,
    /// Whole-fleet current OS patches, cached so a re-filter recomputes without a
    /// refetch; refreshed on force or past [`CURRENT_PATCHES_TTL`].
    fleet_current_os: TenantCache<Vec<Patch>>,
    /// Whole-fleet current third-party patches. Held apart from the OS family so a
    /// query that doesn't ask for it never pays to fetch it.
    fleet_current_sw: TenantCache<Vec<Patch>>,
    /// The current patches of the identity scope last queried, per family, for a
    /// scoped query with no fresh whole-fleet copy to read ([`ScopedPatches`]). One
    /// scope at a time: an entry for another scope is dropped, not served.
    scoped_current_os: TenantCache<ScopedPatches>,
    scoped_current_sw: TenantCache<ScopedPatches>,
    /// Dispatched action jobs, stamped with the tenant they belong to. Mutable and
    /// long-lived — it outlives the IPC call that created it — so it carries the
    /// same tenant check as `last_result`: a tenant switch reads as a miss, and a
    /// forgotten clear can't surface another tenant's dispatch history.
    jobs: Mutex<Option<(TenantKey, Vec<JobReport>)>>,
    /// The batches whose jobs are not in `jobs` yet because they are still
    /// dispatching. Taken before `jobs` when both are held, never the other way.
    dispatching: Arc<Mutex<DispatchRegistry>>,
    /// Monotonic source of `JobReport.id` / `batch_id`.
    job_seq: AtomicU64,
    /// Bumped by [`AppState::clear_jobs`] — every sign-out, sign-in, re-authorization
    /// and tenant switch — *before* it clears. The write path samples it with the
    /// tenant as a [`JobSession`] before its first `.await` and re-checks it under the
    /// slot lock at every store, exactly as `result_epoch` gates the result cache:
    /// the tenant stamp alone cannot see a second operator on the same instance, and
    /// the clear alone cannot stop a plan, dispatch or poll tick already in flight
    /// from writing the departed session's state back afterwards.
    job_epoch: AtomicU64,
    /// Monotonic query generation, bumped by [`AppState::begin_query`]. Before the
    /// frontend queued its runs (it now refuses a silent auto-refresh tick and
    /// queues a manual Run while one is in flight), an auto-refresh tick could fire
    /// while a manual Run was still paging the fleet, and whichever *finished* last
    /// won the cache regardless of which started last. Since the frontend renders the
    /// summary of the run it started last, the two could disagree: the visible table
    /// came from one query while paging, export and the HTML report read another. The
    /// gate stays as the backend's own guarantee against a stale or hand-built
    /// frontend; the overlap that still happens is a query against `plan_action`,
    /// which the cache epochs cover.
    ///
    /// Owned here rather than taken from the frontend's `query_id`, which is a
    /// display hint for dropping stale progress events — a stale or malicious
    /// frontend must not be able to decide which result is authoritative.
    query_generation: AtomicU64,
    /// The lookups/devices/current-patch slots each own their own epoch and
    /// single-flight gate inside [`TenantCache`]; only the result cache, whose
    /// protocol is generation-gated rather than TTL-gated, still keeps one here.
    /// The same guard for the result cache, which was the one tenant-scoped slot
    /// without it. `clear_last_result` used to clear the slot bare, so a whole-fleet
    /// query still in flight at sign-out redeemed a token whose generation and tenant
    /// were both still current and stored the signed-out operator's rows straight
    /// back — after which export, the HTML report and all three paging commands
    /// served them to whoever signed in next. `TenantKey` cannot cover this either:
    /// a second operator on the same instance is the same tenant.
    result_epoch: AtomicU64,
    /// At most one poller at a time, so a burst of batches doesn't spawn N tasks
    /// all hammering `/activities`. Held behind an [`Arc`] so [`JobPollerClaim`] can
    /// own a handle and clear it on drop.
    job_poller_running: Arc<AtomicBool>,
    /// Single-slot confirmation gate — one dialog is open at a time.
    pending_confirm: Mutex<Option<PendingConfirm>>,
    /// The newest query generation the operator has cancelled; a query watches it
    /// for its own ([`Self::query_cancelled`]). A `watch` so a cancel that lands
    /// before the query starts watching is not missed.
    query_cancel: tokio::sync::watch::Sender<u64>,
    /// NinjaOne refused a device filter on `/jobs` this launch, so the poll reads
    /// the whole list (`commands::live_jobs::scoped_running_jobs`). Process-wide: a
    /// refusal is the endpoint's, and a wrong guess costs only bandwidth.
    pub jobs_df_refused: AtomicBool,
    /// What stored queries are still writing to disk; see [`PersistGate`].
    pub persist: PersistGate,
    /// Public exploit data (Microsoft's CVE mapping, CISA's catalog). Process-wide
    /// rather than tenant-stamped: it is the same for every tenant and nothing in it
    /// came from one. Behind an [`Arc`] so its background refresh can own a handle.
    pub exploits: Arc<crate::exploits::ExploitData>,
}

/// The one HTTP client every NinjaOne call and token grant shares.
///
/// Redirects are **not** followed. reqwest's default (`limited(10)`) strips
/// `Authorization` on a cross-host hop but re-sends the *body* on a 307/308, so a
/// redirect from `/ws/oauth/token` would re-POST the client secret, refresh token
/// or PKCE verifier to wherever `Location` pointed, and an acting POST would be
/// dispatched again to a host we never chose. No endpoint we call redirects on
/// success, so a 3xx surfaces as a plain non-2xx error instead.
///
/// Connecting (DNS included) has its own 15 s budget inside the 45 s total. With
/// only the total, a host that never answered the SYN held every attempt for the
/// full 45 s and a read's three retries for minutes. It is 15 s rather than a
/// tighter 10 because a local firewall (LuLu) can stall a freshly built binary's
/// first connect for 7–11 s, and that connect must still succeed. A connect
/// timeout surfaces as `is_connect()`, so an acting POST that never connected is
/// a plain failure — never replayed, and not mistaken for an unknown outcome.
pub(crate) fn build_http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!(
            "ninjaone-patch-toolkit/",
            env!("CARGO_PKG_VERSION")
        ))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("build http client")
}

impl AppState {
    pub fn new() -> Result<Self> {
        let settings = Settings::load_or_recover();

        let http = build_http_client()?;

        let auth = AuthState::new(
            http.clone(),
            settings.instance_base_url.clone(),
            settings.callback_port,
            settings.client_id.clone(),
            settings.actions.enabled,
        );
        let api = NinjaApiClient::new(http, auth.clone());

        Ok(Self::from_parts(auth, api, settings))
    }

    /// Every field's starting value, in one place. `new()` and the test-only
    /// `seeded()` differ only in where the client and settings come from; they used
    /// to spell out the whole field list twice, so a new field could be initialized
    /// one way in production and another (or not at all) in the tests.
    fn from_parts(auth: AuthState, api: NinjaApiClient, settings: Settings) -> Self {
        Self {
            auth,
            api,
            settings: Mutex::new(settings),
            settings_write: tokio::sync::Mutex::const_new(()),
            last_result: Mutex::new(None),
            lookups_cache: TenantCache::default(),
            fleet_devices_cache: TenantCache::default(),
            fleet_current_os: TenantCache::default(),
            fleet_current_sw: TenantCache::default(),
            scoped_current_os: TenantCache::default(),
            scoped_current_sw: TenantCache::default(),
            jobs: Mutex::new(None),
            dispatching: Arc::default(),
            // Seeded from the clock, not 1: the audit log joins a job's records by
            // these ids and outlives the process, so ids that restarted every
            // launch let one launch's close read as another's. Milliseconds stay
            // well inside what a JS number holds exactly.
            job_seq: AtomicU64::new(Timestamp::now().as_millisecond().max(1) as u64),
            job_epoch: AtomicU64::new(0),
            query_generation: AtomicU64::new(0),
            result_epoch: AtomicU64::new(0),
            job_poller_running: Arc::new(AtomicBool::new(false)),
            pending_confirm: Mutex::new(None),
            query_cancel: tokio::sync::watch::Sender::new(0),
            jobs_df_refused: AtomicBool::new(false),
            persist: PersistGate::default(),
            exploits: Arc::default(),
        }
    }

    /// Snapshot of settings for use across `.await` points without holding the lock.
    pub fn settings_snapshot(&self) -> Settings {
        self.settings.lock().map(|g| g.clone()).unwrap_or_else(|p| {
            // A poisoned lock still holds the real settings — recover them (and warn)
            // rather than silently defaulting, which would point queries at the
            // wrong instance/tenant.
            warn!("settings mutex poisoned; recovering the last-known settings");
            p.into_inner().clone()
        })
    }

    /// Seeds the in-memory settings without a disk write. Tests only: production
    /// writers go through [`Self::write_settings`].
    #[cfg(test)]
    pub fn seed_settings(&self, next: Settings) {
        self.replace_settings(next);
    }

    /// Replaces the in-memory settings. Only [`Self::write_settings`], once the new
    /// value is safely on disk, calls this.
    fn replace_settings(&self, next: Settings) {
        *self
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
    }

    /// The one settings write: takes the writer lock, re-reads `settings.json`
    /// ([`Settings::rebased_on_disk`], so a second app instance's change is kept),
    /// edits that, saves it on a blocking thread and publishes it in memory only
    /// once it is on disk.
    ///
    /// `save_settings` and the preset commands each hand-rolled that sequence
    /// against a `pub` lock, so a third writer that skipped the lock would have
    /// silently lost a concurrent save's change. The guard comes back in the result:
    /// a writer with follow-up effects (re-pointing auth at a new tenant, a keyring
    /// write) keeps later writers out until those have landed too.
    pub async fn write_settings<R>(
        &self,
        edit: impl FnOnce(&mut Settings) -> R,
    ) -> Result<SettingsWrite<'_, R>> {
        let writer = self.settings_write.lock().await;
        // From the file, under the writer lock: another app instance may have saved
        // since this one loaded, and editing the stale snapshot would revert it.
        let snapshot = self.settings_snapshot();
        let mut next =
            tauri::async_runtime::spawn_blocking(move || Settings::rebased_on_disk(snapshot))
                .await
                .context("reading settings")?;
        let out = edit(&mut next);
        let to_disk = next.clone();
        tauri::async_runtime::spawn_blocking(move || to_disk.save())
            .await
            .context("saving settings")??;
        self.replace_settings(next.clone());
        Ok(SettingsWrite {
            out,
            settings: next,
            writer,
        })
    }

    /// The current tenant, as [`QueryToken::tenant_label`] spells it — for reading
    /// back on-disk state stamped with it (the run history).
    pub fn tenant_label(&self) -> String {
        self.tenant_key().label()
    }

    /// The tenant (instance + client id) that owns freshly cached data. Cheap — a
    /// brief settings lock cloning two fields, never held across `.await`. Compared
    /// at every cache read so switching tenant invalidates the caches structurally.
    fn tenant_key(&self) -> TenantKey {
        match self.settings.lock() {
            Ok(g) => TenantKey {
                instance_base_url: g.instance_base_url.clone(),
                client_id: g.client_id.clone(),
            },
            // A poisoned lock still holds the real settings — recover the identity
            // rather than defaulting, which would mis-scope every cache.
            Err(p) => {
                let g = p.into_inner();
                TenantKey {
                    instance_base_url: g.instance_base_url.clone(),
                    client_id: g.client_id.clone(),
                }
            }
        }
    }

    /// Organization id → name, read straight out of the cached lookups.
    ///
    /// For the action planner, which needs nothing else.
    pub async fn org_names(&self) -> Result<HashMap<i64, String>> {
        let set = self.lookups().await?;
        Ok(set.orgs.iter().map(|o| (o.id, o.name.clone())).collect())
    }

    /// Orgs/locations/roles used to label patch rows, served from a short-TTL
    /// cache. Fetches the three concurrently on a miss. The lock is never held
    /// across the `.await`.
    ///
    /// Returns the cached `Arc` itself. This used to copy all three lists into three
    /// fresh `Arc<Vec<_>>`s on every call, so `list_orgs` paid for the locations and
    /// roles it discarded and then cloned the orgs a second time to return them.
    pub async fn lookups(&self) -> Result<Arc<LookupSet>> {
        let key = self.tenant_key();
        let (set, _) = self
            .lookups_cache
            .get_or_fetch(&key, LOOKUP_TTL, "lookups", || async {
                // Each optional feed reports whether it fell back, so the set is
                // stored as degraded — capped at FORCE_MIN_INTERVAL rather than
                // LOOKUP_TTL — and a blip is retried within a minute instead of
                // being served as the answer for five.
                let (orgs, locations, roles, device_groups) = tokio::try_join!(
                    self.api.organizations(),
                    async {
                        // Locations only supply optional row labels, so a failure
                        // here is non-fatal — fall back to none, but warn so a
                        // tenant-wide locations outage isn't silently rendered as
                        // blank location names.
                        Ok::<_, anyhow::Error>(self.api.all_locations().await.inspect_err(|e| {
                            warn!(error = %e, "locations fetch failed; rows will omit location names until a retry");
                        }))
                    },
                    self.api.roles(),
                    async {
                        // Groups only feed one optional facet; a token or tenant that
                        // cannot list them loses that picker, not every query.
                        Ok::<_, anyhow::Error>(self.api.device_groups().await.inspect_err(|e| {
                            warn!(error = %e, "device groups fetch failed; the Group filter will be empty until a retry");
                        }))
                    },
                )?;
                let degraded = locations.is_err() || device_groups.is_err();
                let refused = |e: &anyhow::Error| {
                    crate::api::status_of(e) == Some(reqwest::StatusCode::FORBIDDEN)
                };
                Ok(Fetched {
                    value: LookupSet {
                        orgs,
                        roles,
                        locations_error: locations.as_ref().err().map(|e| format!("{e:#}")),
                        device_groups_error: device_groups
                            .as_ref()
                            .err()
                            .filter(|e| !refused(e))
                            .map(|e| format!("{e:#}")),
                        locations: locations.unwrap_or_default(),
                        device_groups: device_groups.unwrap_or_default(),
                    },
                    degraded,
                })
            })
            .await?;
        Ok(set)
    }

    /// Drops the cached lookups when a list in them is missing because its fetch
    /// failed, for the operator's Retry: the degraded set is otherwise served for a
    /// minute or more, and the click would get the same error back unasked. A complete
    /// set stays, and so does everything else ([`Self::clear_lookups_cache`] is for a
    /// tenant change).
    pub fn forget_failed_lookups(&self) {
        let failed = self
            .lookups_cache
            .peek_stale(&self.tenant_key())
            .is_some_and(|set| set.locations_error.is_some() || set.device_groups_error.is_some());
        if failed {
            self.lookups_cache.invalidate();
        }
    }

    /// Whole-fleet device inventory (no `df`) and the time it was fetched, served
    /// from a long-TTL cache so identity facets can be applied client-side without
    /// re-pulling the fleet on every scope change. Fetches on a miss / past
    /// [`DEVICE_TTL`]. The lock is never held across the `.await`.
    ///
    /// The inventory carries Needs Reboot and the offline exclusion and is cached for
    /// [`DEVICE_TTL`] — longer than the patch families, and a forced refresh does
    /// not shorten it — so both callers that report on it say how old it is: the
    /// query folds it into its "data as of" time, and the action planner shows how
    /// current the online/offline status behind its offline guardrail is.
    pub async fn fleet_devices_with_time(
        &self,
        on_progress: Option<&ProgressFn<'_>>,
    ) -> Result<(Arc<Vec<Device>>, Timestamp)> {
        let key = self.tenant_key();
        self.fleet_devices_cache
            .get_or_fetch(&key, DEVICE_TTL, "device inventory", || {
                self.fetch_inventory(on_progress, HEALTH_GRACE)
            })
            .await
    }

    /// Pages the inventory and, beside it, the health feed its reboot reasons and
    /// vulnerability counts come from, giving the health feed `health_grace` more once
    /// the inventory is in.
    ///
    /// Fetched together so both share the inventory's TTL and its invalidation after
    /// a reboot. Only the inventory is required: a health feed the token cannot read,
    /// or one still paging when the grace runs out, costs what it carries, not the
    /// query — and only until the degraded cap (a minute at first, backing off if the
    /// feed keeps failing), not for the full [`DEVICE_TTL`]. An inventory that fails
    /// does so at once, without waiting for health.
    async fn fetch_inventory(
        &self,
        on_progress: Option<&ProgressFn<'_>>,
        health_grace: Duration,
    ) -> Result<Fetched<Vec<Device>>> {
        let inventory = self.api.devices(None, on_progress);
        let health = self.api.device_health();
        tokio::pin!(inventory, health);
        let mut answered = None;
        let mut devices = loop {
            tokio::select! {
                devices = &mut inventory => break devices?,
                health = &mut health, if answered.is_none() => answered = Some(health),
            }
        };
        let health = match answered {
            Some(health) => health,
            None => tokio::time::timeout(health_grace, health)
                .await
                .unwrap_or_else(|_| {
                    Err(anyhow::anyhow!(
                        "still paging {} s after the inventory was in",
                        health_grace.as_secs()
                    ))
                }),
        };
        let degraded = match health {
            Ok(health) => {
                apply_health(&mut devices, health);
                false
            }
            Err(e) => {
                warn!(error = %e, "device health fetch failed; reboot reasons omitted until a retry");
                true
            }
        };
        Ok(Fetched {
            value: devices,
            degraded,
        })
    }

    /// The location plan a long patch feed is sliced by, from whatever is already in
    /// hand: the device inventory however stale (balanced by device count), else the
    /// cached location list (every location weighted alike). Never a fetch.
    ///
    /// `scope` is the one the feed is asked for, `None` for the whole fleet's. Only
    /// the locations it can reach are planned: a plan of the whole fleet's cut a
    /// one-organization feed into slices made mostly of locations outside it —
    /// uneven, empty, or none at all when the fleet has too many to name.
    ///
    /// Stale is fine because a plan is only a proposal: the slices are paged only if
    /// their sizes add up to the whole feed's (`NinjaApiClient::paged_in_slices`).
    /// An inventory that cannot be cut — one location, a device with none — is an
    /// answer, not a miss, so the location list is not tried behind it: it could
    /// only propose slices the sizes then refuse.
    pub fn slice_plan_in_hand(&self, scope: Option<&IdentityScope>) -> Option<SlicePlan> {
        let key = self.tenant_key();
        match self.fleet_devices_cache.peek_stale(&key) {
            Some(devices) => SlicePlan::from_devices(
                devices
                    .iter()
                    .filter(|device| scope.is_none_or(|s| s.names(device))),
            ),
            None => self.lookups_cache.peek_stale(&key).and_then(|set| {
                SlicePlan::from_locations(
                    set.locations
                        .iter()
                        .filter(|location| scope.is_none_or(|s| s.may_hold(location)))
                        .map(|location| location.id),
                )
            }),
        }
    }

    /// [`Self::slice_plan_in_hand`], waiting for the lookups when neither they nor
    /// an inventory are cached yet — the first query of a session.
    ///
    /// The third-party feed used to wait here for a *fresh inventory*, so on a cold
    /// start the two longest fetches of a query ran one after the other: the feed
    /// did not open until every page of `/devices-detailed` was in. The lookups are
    /// a handful of requests the query needs anyway, behind the same single-flight
    /// gate its own lookup leg takes. A failed lookup is that leg's error to
    /// surface; here it only means the feed is paged whole.
    async fn slice_plan(&self, scope: Option<&IdentityScope>) -> Option<SlicePlan> {
        let key = self.tenant_key();
        if self.fleet_devices_cache.peek_stale(&key).is_none()
            && self.lookups_cache.peek_stale(&key).is_none()
        {
            let _ = self.lookups().await;
        }
        self.slice_plan_in_hand(scope)
    }

    /// Whole-fleet current patches (no `df`) for the requested families, cached so a
    /// re-filter recomputes without a refetch. `force` (an auto-refresh tick or the
    /// manual refresh) trades [`CURRENT_PATCHES_TTL`] for [`FORCE_MIN_INTERVAL`] to
    /// pull fresh patch state mid-patching without letting a fast cadence become a
    /// refetch loop.
    ///
    /// `include_os` / `include_sw` come from the query's `PatchType`. A family that
    /// wasn't asked for is neither fetched nor returned — `run_query` would discard
    /// it anyway, and the third-party feed is large enough that fetching it
    /// unconditionally dominated the query. Any locks are released before the
    /// `.await`s.
    pub async fn fleet_current_patches(
        &self,
        force: bool,
        include_os: bool,
        include_sw: bool,
        scope: Option<&IdentityScope>,
        on_os: Option<&ProgressFn<'_>>,
        on_sw: Option<&ProgressFn<'_>>,
    ) -> Result<CurrentPatches> {
        let key = self.tenant_key();

        // Each family resolves through its own single-flight gate, so an OS-only
        // query never waits on an in-flight third-party fetch it doesn't need.
        //
        // `join!`, not `try_join!`: the two families are independent and each caches
        // its own result, so cancelling the sibling on the first error threw away a
        // whole-fleet feed that had already been paged — the third-party one runs to
        // six figures and is usually the longest fetch in the query. Both now finish
        // and cache; the `?` below still fails the call on either error.
        let (os_hit, sw_hit) = tokio::join!(
            async {
                match include_os {
                    true => self
                        .current_family(Family::Os, &key, force, scope, on_os)
                        .await
                        .map(Some),
                    false => Ok(None),
                }
            },
            async {
                match include_sw {
                    true => self
                        .current_family(Family::Software, &key, force, scope, on_sw)
                        .await
                        .map(Some),
                    false => Ok(None),
                }
            },
        );
        let (os_hit, sw_hit) = (os_hit?, sw_hit?);

        let unfetched = || (Arc::new(Vec::new()), None, false);
        let (os, os_at, os_scoped) =
            os_hit.map_or_else(unfetched, |hit| (hit.rows, Some(hit.at), hit.scoped));
        let (sw, sw_at, sw_scoped) =
            sw_hit.map_or_else(unfetched, |hit| (hit.rows, Some(hit.at), hit.scoped));

        Ok(CurrentPatches {
            os,
            sw,
            // The UI's "patch data as of …" must not over-promise: with two families
            // fetched at different times the data as a whole is only as fresh as the
            // older one.
            fetched_at: [os_at, sw_at]
                .into_iter()
                .flatten()
                .min()
                .unwrap_or_else(Timestamp::now),
            os_fetched_at: os_at,
            sw_fetched_at: sw_at,
            os_scoped,
            sw_scoped,
        })
    }

    /// One family of current patches for a query: the whole fleet's, or — for a
    /// query with an identity scope and no fresh whole-fleet copy to read — that
    /// scope's alone.
    ///
    /// A fresh whole-fleet copy answers every scope, so it is read first and a
    /// re-filter over it still costs nothing. Without one, an unscoped query fetches
    /// the fleet as it always did, and a scoped one asks NinjaOne for its scope
    /// (`IdentityScope::df`, the clause the install history already sends) and keeps
    /// the answer in the scoped slot. The clause is a saving, never the boundary:
    /// `assemble_result` scopes the rows client-side whichever slot they came from,
    /// so a clause NinjaOne drops costs a larger download, not a wider result.
    async fn current_family(
        &self,
        family: Family,
        key: &TenantKey,
        force: bool,
        scope: Option<&IdentityScope>,
        on_progress: Option<&ProgressFn<'_>>,
    ) -> Result<FamilyHit> {
        let ttl = current_patches_ttl(force);
        let (whole, scoped, label) = match family {
            Family::Os => (
                &self.fleet_current_os,
                &self.scoped_current_os,
                "current OS patches",
            ),
            Family::Software => (
                &self.fleet_current_sw,
                &self.scoped_current_sw,
                "current software patches",
            ),
        };
        let Some(scope) = scope.filter(|_| whole.peek(key, ttl).is_none()) else {
            let (rows, at) = whole
                .get_or_fetch(key, ttl, label, || async {
                    self.fetch_current(family, None, on_progress)
                        .await
                        .map(Fetched::complete)
                })
                .await?;
            return Ok(FamilyHit {
                rows,
                at,
                scoped: false,
            });
        };

        // Another scope's copy is not this scope's: dropped, so the fetch below
        // runs rather than hitting it.
        if scoped
            .peek_stale(key)
            .is_some_and(|held| held.scope != *scope)
        {
            scoped.invalidate();
        }
        let (held, at) = scoped
            .get_or_fetch(key, ttl, label, || async {
                let rows = self.fetch_current(family, Some(scope), on_progress).await?;
                Ok(Fetched::complete(ScopedPatches {
                    scope: scope.clone(),
                    rows: Arc::new(rows),
                }))
            })
            .await?;
        if held.scope == *scope {
            return Ok(FamilyHit {
                rows: Arc::clone(&held.rows),
                at,
                scoped: true,
            });
        }
        // A query for another scope stored while this one waited at the gate. The
        // frontend does not overlap queries, so this is a hand-built caller's path:
        // answered correctly, and not cached over the other's copy.
        let rows = self.fetch_current(family, Some(scope), on_progress).await?;
        Ok(FamilyHit {
            rows: Arc::new(rows),
            at: Timestamp::now(),
            scoped: true,
        })
    }

    /// Pages one family's current patches for `scope` (the whole fleet when `None`).
    async fn fetch_current(
        &self,
        family: Family,
        scope: Option<&IdentityScope>,
        on_progress: Option<&ProgressFn<'_>>,
    ) -> Result<Vec<Patch>> {
        let df = scope.map(IdentityScope::df);
        match family {
            Family::Os => self.api.fleet_os_patches(df, None, on_progress).await,
            Family::Software => {
                let plan = self.slice_plan(scope).await;
                self.api
                    .fleet_software_patches_sliced(df, plan.as_ref(), on_progress)
                    .await
            }
        }
    }

    /// Drops cached lookups so a different tenant (after sign-out or an instance
    /// change) doesn't see stale org/location/role names. Also drops the whole-fleet
    /// device/patch caches, which are likewise tenant-scoped.
    pub fn clear_lookups_cache(&self) {
        // Bump-then-clear, so both interleavings of a racing write lose. This slot
        // used to be cleared bare — an in-flight lookups fetch wrote its rows
        // straight back and restarted LOOKUP_TTL on them, and the tenant stamp
        // cannot catch it because the case it happens on (a same-tenant sign-out)
        // has the same stamp. That ordering now lives in `TenantCache::invalidate`
        // rather than being restated per slot.
        self.lookups_cache.invalidate();
        // Through the epoch-bumping invalidators, not by clearing the slots here — a
        // tenant switch is exactly when a long whole-fleet fetch is likely still in
        // flight, and a bare clear would let it store its rows straight back.
        self.invalidate_fleet_devices();
        self.invalidate_current_patches();
    }

    /// Claims the next query generation and records the tenant the query is starting
    /// under. Call once at the *start* of a query and hand the token back to
    /// [`store_last_result_if_current`].
    ///
    /// [`store_last_result_if_current`]: Self::store_last_result_if_current
    pub fn begin_query(&self) -> QueryToken {
        QueryToken {
            generation: self.query_generation.fetch_add(1, Ordering::SeqCst) + 1,
            tenant: self.tenant_key(),
            result_epoch: self.result_epoch.load(Ordering::SeqCst),
        }
    }

    /// Cancels every query started so far. One started after this is untouched: the
    /// cancel names the generations it covers, so a Cancel pressed as a query
    /// finishes cannot reach the next one.
    pub fn cancel_queries(&self) {
        let latest = self.query_generation.load(Ordering::SeqCst);
        self.query_cancel
            .send_modify(|cancelled| *cancelled = (*cancelled).max(latest));
    }

    /// Resolves once the operator cancels the query `token` was claimed for, and
    /// never otherwise. `query_patches` races its fetch against this and drops the
    /// fetch — the requests in flight with it — when it wins.
    pub fn query_cancelled(&self, token: &QueryToken) -> impl Future<Output = ()> + 'static {
        let mut cancel = self.query_cancel.subscribe();
        let generation = token.generation;
        async move {
            // The sender lives in `AppState`; were it gone, nothing could cancel.
            if cancel.wait_for(|&c| c >= generation).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Stores a query result for paging and export, **unless** a newer query has
    /// started or the tenant changed while this one was in flight. Returns whether
    /// the write happened.
    ///
    /// Three races close here, and they need different treatment:
    ///
    /// *Supersession.* Ordering by completion rather than by start let an
    /// auto-refresh tick clobber a manual Run: the two used to overlap, a warm cache
    /// can let either finish first, and the frontend renders the summary of the run
    /// *it* started last. The frontend now queues runs rather than overlapping them,
    /// so this is the backend's defence against a stale or hand-built frontend, not
    /// a routine path. Dropping the superseded write keeps the cache — read by
    /// export, the HTML report and row paging — consistent with the summary on
    /// screen.
    ///
    /// *Tenant drift.* The stamp is taken from the token, i.e. the tenant the query
    /// started under, not from the tenant that happens to be current now. A
    /// whole-fleet fetch runs for minutes; stamping at write time meant a result
    /// fetched under the old tenant could be labelled with the new one if the
    /// operator switched instance mid-query — the one way the tenant defense could be
    /// *wrong* rather than merely miss. A drifted result is dropped rather than
    /// stored under either key.
    ///
    /// *Session clearing.* A sign-out, sign-in or re-authorization bumps
    /// `result_epoch` before it clears the slot. The tenant stamp is blind to this —
    /// a second operator on the same instance produces an identical `TenantKey` — and
    /// so is the generation, since clearing the session starts no new query. Without
    /// the epoch, an in-flight whole-fleet query simply stored the departing
    /// operator's rows back over the clear.
    ///
    /// A poisoned cache is warned (not panicked) so the failure is observable but the
    /// app survives.
    pub fn store_last_result_if_current(
        &self,
        token: QueryToken,
        result: QueryResult,
    ) -> StoreOutcome {
        if token.tenant != self.tenant_key() {
            return StoreOutcome::TenantChanged;
        }
        match self.last_result.lock() {
            Ok(mut slot) => {
                // Checked under the lock so a query that started between the caller's
                // last look and here cannot still lose to us.
                if self.query_generation.load(Ordering::SeqCst) != token.generation {
                    return StoreOutcome::Superseded;
                }
                // Read under the slot lock, exactly like the three fleet caches: the
                // invalidator bumps *before* it clears, so a store landing either side
                // of the clear sees the new epoch and declines. Without this the result
                // slot was the one place a sign-out could be silently undone.
                if self.result_epoch.load(Ordering::SeqCst) != token.result_epoch {
                    return StoreOutcome::SessionCleared;
                }
                let displaced = slot.replace(CachedResult {
                    tenant: token.tenant,
                    result: Arc::new(result),
                    // Both memos are built on first request, not here: most queries
                    // are never grouped or re-sorted, and doing either over the whole
                    // fleet eagerly would pay for a view the operator may not open.
                    groups: None,
                    sorted: None,
                });
                // Release the lock before the previous result is freed: it can be the
                // last handle on a whole-fleet row set, and freeing that under a `std`
                // mutex on an async worker stalls every paging read behind it.
                drop(slot);
                drop(displaced);
                StoreOutcome::Stored
            }
            // Once poisoned the slot stays poisoned: `with_current_result` returns
            // `Err(CachePoisoned)`, so export, the HTML report and row paging all
            // fail outright rather than serving the prior query. Warn so that shows
            // up in the log as the cause.
            Err(_) => {
                warn!("result cache poisoned; export, report and paging will now fail");
                StoreOutcome::Poisoned
            }
        }
    }

    /// Runs `f` against the cached result **iff** it belongs to the current tenant,
    /// under the lock (keep `f` cheap — no `.await`). `Ok(None)` = nothing cached for
    /// this tenant (never queried, or a tenant switch invalidated it); `Err` = a
    /// poisoned lock. The sole read path, so the tenant check can't be bypassed.
    pub fn with_current_result<T>(
        &self,
        f: impl FnOnce(&QueryResult) -> T,
    ) -> Result<Option<T>, CachePoisoned> {
        let key = self.tenant_key();
        let guard = self.last_result.lock().map_err(|_| CachePoisoned)?;
        Ok(match guard.as_ref() {
            Some(c) if c.tenant == key => Some(f(&c.result)),
            _ => None,
        })
    }

    /// Takes a *handle* on the cached result for the current tenant, releasing the
    /// lock immediately.
    ///
    /// For readers that need the whole result for a long time — the Excel export and
    /// the HTML report, both of which then hand it to `spawn_blocking` — this is the
    /// right shape: an `Arc` bump under the lock instead of an O(rows) deep copy that
    /// blocks every paging command for its duration. Prefer
    /// [`Self::with_current_result`] when a cheap projection will do.
    pub fn current_result_handle(&self) -> Result<Option<Arc<QueryResult>>, CachePoisoned> {
        let key = self.tenant_key();
        let guard = self.last_result.lock().map_err(|_| CachePoisoned)?;
        Ok(match guard.as_ref() {
            Some(c) if c.tenant == key => Some(Arc::clone(&c.result)),
            _ => None,
        })
    }

    /// Phase one of a memoized read: a handle on the current tenant's result plus
    /// the sort order memoized for `sort`, if there is one. The lock is held for two
    /// `Arc` bumps.
    ///
    /// The memo used to be *built* here, under the lock: the first sorted page of a
    /// six-figure fleet ran the whole `O(n log n)` sweep holding the mutex every
    /// paging command and the export take, on an async worker. Now a miss hands back
    /// the handle; the caller builds the order off the runtime
    /// (`spawn_blocking`) and offers it back through [`Self::store_sort_memo`].
    pub fn sort_memo(&self, sort: RowSort) -> Result<Option<Memo<Vec<u32>>>, CachePoisoned> {
        self.memo(|c| match &c.sorted {
            Some((s, o)) if *s == sort => Some(Arc::clone(o)),
            _ => None,
        })
    }

    /// Phase two: keeps `order` as the memo for `sort` — **only** if `result` is
    /// still the cached result. A query that finished (or a sign-out that landed)
    /// while the order was being built has replaced or cleared the slot, and an
    /// index permutation over the old rows would page the new ones in a meaningless
    /// order. Checked by identity (`Arc::ptr_eq`), which is exact: the slot never
    /// re-wraps a result it already holds.
    pub fn store_sort_memo(&self, result: &Arc<QueryResult>, sort: RowSort, order: Arc<Vec<u32>>) {
        self.store_memo(result, |c| c.sorted = Some((sort, order)));
    }

    /// [`Self::sort_memo`] for the grouping: the handle plus the groups memoized for
    /// `group_by`, if any. Same reason and same two-phase shape.
    pub fn group_memo(
        &self,
        group_by: GroupBy,
    ) -> Result<Option<Memo<Vec<PatchGroup>>>, CachePoisoned> {
        self.memo(|c| match &c.groups {
            Some((g, v)) if *g == group_by => Some(Arc::clone(v)),
            _ => None,
        })
    }

    /// [`Self::store_sort_memo`] for the grouping, with the same identity check.
    pub fn store_group_memo(
        &self,
        result: &Arc<QueryResult>,
        group_by: GroupBy,
        groups: Arc<Vec<PatchGroup>>,
    ) {
        self.store_memo(result, |c| c.groups = Some((group_by, groups)));
    }

    fn memo<T>(
        &self,
        read: impl FnOnce(&CachedResult) -> Option<Arc<T>>,
    ) -> Result<Option<Memo<T>>, CachePoisoned> {
        let key = self.tenant_key();
        let guard = self.last_result.lock().map_err(|_| CachePoisoned)?;
        Ok(match guard.as_ref() {
            Some(c) if c.tenant == key => Some(Memo {
                result: Arc::clone(&c.result),
                memo: read(c),
            }),
            _ => None,
        })
    }

    fn store_memo(&self, result: &Arc<QueryResult>, write: impl FnOnce(&mut CachedResult)) {
        let key = self.tenant_key();
        if let Ok(mut guard) = self.last_result.lock()
            && let Some(cached) = guard.as_mut()
            && cached.tenant == key
            && Arc::ptr_eq(&cached.result, result)
        {
            write(cached);
        }
    }

    /// Both phases of [`Self::sort_memo`] composed synchronously, building the order
    /// on the calling thread with the lock released. The paging command does the
    /// same with the build on `spawn_blocking`; this is the form the memo tests use.
    #[cfg(test)]
    pub fn with_sorted_result<T>(
        &self,
        sort: Option<RowSort>,
        f: impl FnOnce(&[PatchRow], Option<&[u32]>) -> T,
    ) -> Result<Option<T>, CachePoisoned> {
        let Some(sort) = sort else {
            return Ok(self
                .current_result_handle()?
                .map(|result| f(&result.rows, None)));
        };
        let Some(Memo { result, memo }) = self.sort_memo(sort)? else {
            return Ok(None);
        };
        let order = memo.unwrap_or_else(|| {
            let order = Arc::new(sort_order(&result.rows, sort));
            self.store_sort_memo(&result, sort, Arc::clone(&order));
            order
        });
        Ok(Some(f(&result.rows, Some(&order))))
    }

    /// Drops the cached query result after sign-out or an instance change. The tenant
    /// stamp already makes a stale read impossible (a switch reads as a miss); this
    /// reclaims the memory promptly and wipes rows on an explicit sign-out of the same
    /// tenant, which the stamp alone would not.
    pub fn clear_last_result(&self) {
        // Bumped *before* the slot is cleared, for the same reason
        // `invalidate_current_patches` does it: a whole-fleet query runs for minutes,
        // so one is routinely in flight at sign-out. The store re-reads this under the
        // slot lock, so whichever order the two interleave, the write loses.
        self.result_epoch.fetch_add(1, Ordering::SeqCst);
        let old = match self.last_result.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        // Freed after the lock is released, as `TenantCache::invalidate` does: the
        // rows can be a whole fleet's.
        drop(old);
    }

    /// Drops **only** the whole-fleet current-patch caches — both families, since an
    /// apply can move either.
    ///
    /// Called after a mutating action: the device's pending list is about to
    /// change, and [`CURRENT_PATCHES_TTL`] would otherwise keep serving pre-action
    /// data for up to two minutes. `clear_lookups_cache` is the wrong tool here —
    /// it also drops the 15-minute device inventory and the org/location/role
    /// lookups, neither of which a patch action can affect.
    pub fn invalidate_current_patches(&self) {
        // Each family owns its own epoch; `invalidate` bumps before clearing so a
        // fetch about to store sees the bump and drops its write.
        self.fleet_current_os.invalidate();
        self.fleet_current_sw.invalidate();
        // The scoped copies describe the same devices the action just changed.
        self.scoped_current_os.invalidate();
        self.scoped_current_sw.invalidate();
    }

    /// One family of current patches covering `targets` **if it is already cached**
    /// for the current tenant, with its fetch time — never fetches. `None` on a miss,
    /// a tenant change, or `PatchType::All` (there is no combined slot).
    ///
    /// The whole-fleet copy covers any device. A scoped copy covers only the devices
    /// its scope names, so it is offered only when `in_scope` says every target is
    /// in that scope (the caller checks the inventory, `IdentityScope::names`) — a
    /// device it never asked about would otherwise read as "nothing approved". The
    /// fresher of the two wins.
    ///
    /// Served past [`CURRENT_PATCHES_TTL`]: the TTL decides when a *query* refetches,
    /// while this feeds the Apply-all preview, which states the fetch time rather
    /// than hiding older data. A post-action invalidation still clears the slots, so
    /// the preview never counts patches the last apply may already have installed.
    pub fn cached_current_patches(
        &self,
        family: crate::model::PatchType,
        in_scope: impl Fn(&IdentityScope) -> bool,
    ) -> Option<(Arc<Vec<Patch>>, Timestamp)> {
        use crate::model::PatchType;
        let (whole, scoped) = match family {
            PatchType::Os => (&self.fleet_current_os, &self.scoped_current_os),
            PatchType::Software => (&self.fleet_current_sw, &self.scoped_current_sw),
            PatchType::All => return None,
        };
        let key = self.tenant_key();
        let scoped = scoped
            .peek(&key, Duration::MAX)
            .filter(|(held, _)| in_scope(&held.scope))
            .map(|(held, at)| (Arc::clone(&held.rows), at));
        [whole.peek(&key, Duration::MAX), scoped]
            .into_iter()
            .flatten()
            .max_by_key(|(_, at)| *at)
    }

    /// Drops **only** the device inventory. A reboot flips `os.needsReboot`, and
    /// [`DEVICE_TTL`] is 15 minutes — long enough to render the reboot invisible.
    pub fn invalidate_fleet_devices(&self) {
        self.fleet_devices_cache.invalidate();
    }

    /// The device, current-OS and current-software cache epochs, for tests that
    /// assert an invalidation did (or did not) happen without racing a fetch.
    #[cfg(test)]
    pub(crate) fn cache_epochs(&self) -> (u64, u64, u64) {
        (
            self.fleet_devices_cache.epoch(),
            self.fleet_current_os.epoch(),
            self.fleet_current_sw.epoch(),
        )
    }
}

#[cfg(test)]
impl AppState {
    /// An already-authenticated state whose API client points at `base_url`, for
    /// tests that exercise the whole-fleet caches against a mock NinjaOne server.
    /// Mirrors [`AuthState::seeded`]; the settings carry the same base url so the
    /// tenant stamp matches what the caches record.
    fn seeded(base_url: String) -> Self {
        let http = reqwest::Client::new();
        let auth = AuthState::seeded(http.clone(), base_url.clone(), "test-token");
        let api = NinjaApiClient::new(http, auth.clone());
        let settings = Settings {
            instance_base_url: base_url,
            ..Settings::default()
        };
        Self::from_parts(auth, api, settings)
    }
}

#[cfg(test)]
mod tests;
