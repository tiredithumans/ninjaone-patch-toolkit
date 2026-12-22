# Query result cache and whole-fleet prefetch

Contract lines: [AGENTS.md → Domain rules](../../AGENTS.md#domain-rules--read-the-file-before-you-change-the-domain).
Code: `src-tauri/src/state.rs` (`AppState`), `src-tauri/src/state/cache.rs` (`TenantCache`),
`src-tauri/src/commands/patches.rs` (`query_patches`, `run_query`, `assemble_result`),
`src-tauri/src/rows/`.

## One cache protocol, one type

`TenantCache<T>` (`state/cache.rs`) owns the whole protocol every TTL'd slot needs:

1. sample the epoch on *entry*, before the first probe;
2. probe the slot — tenant match **and** within the TTL on both clocks — and return a hit;
3. take the single-flight gate, so the loser of a race waits instead of paging a
   six-figure feed a second time;
4. re-probe under the gate, which is what turns that wait into a cache hit — and if the
   fetch it waited on *failed* (the gate's failure count moved while it was parked, same
   tenant), return that error instead of fetching again;
5. store only if the epoch is unchanged when the slot lock is retaken;
6. a degraded fetch (an optional sub-feed failed and fell back to empty) stores under a
   capped TTL, `FORCE_MIN_INTERVAL` doubling with each consecutive degraded store, never
   (until it backs off that far) the slot's full TTL.

Step 2 ages an entry with `state::stamp::Stamp`, which reads the monotonic and the wall clock
at the store and takes the longer of the two ages. The TTL used to run on `Instant` alone,
chosen because a wall clock can be set back, but an `Instant` stops while a Mac or Linux
machine sleeps: an inventory fetched before the lid closed was served as current the next
morning, with last night's online/offline status. A wall clock that moved backwards gives a
negative age, which is ignored, so the monotonic one still decides there. A clock stepped
*forward* expires entries early, which costs one refetch. The confirm token's five minutes
use the same `Stamp`. The other `Instant`s stay as they are, because a sleep only makes them
wait longer and never passes old data off as new: the exploit feeds' retry backoff (their
staleness is on the wall clock), the shared 429 pause (at most a minute), and the run
history's skip of an *identical* record.

Step 5 is the subtle one. Without it, a fetch already in flight when an invalidation
lands writes its pre-invalidation rows straight back and restarts the TTL on exactly
the data the caller wanted gone — and the tenant stamp cannot cover it, because a
sign-out or a post-action invalidation is the *same* tenant.

Step 1 used to come after the gate, while the caller had read its tenant key before
calling. A tenant switch that landed while a caller was parked behind another fetch
went unseen, and the store went ahead under the departed tenant's key. Sampled at
entry, any invalidation during the wait declines the store. The cost is that a caller
which waited across a same-tenant invalidation does not cache its fresh fetch; the next
caller does.

Step 4's failure half mirrors auth's `refresh_lock`. Only successes used to be shared:
when the leader's fetch failed, each waiter took the gate in turn and re-ran the whole
fetch serially, so four lookups against an unreachable instance took about five minutes
to fail. The gate now holds the last failure (tenant + message) beside a counter read on
entry; a caller that arrives after the failure did not wait on it and fetches afresh.

Step 6 exists because the fallbacks were cached exactly like a clean fetch: a `/groups`
or `/locations` failure left the Group filter or the location names blank for the full
five-minute `LOOKUP_TTL`, a `/queries/device-health` failure hid every reboot reason for
the fifteen-minute `DEVICE_TTL`, and a forced refresh cleared neither. The fetch closure
returns `Fetched { value, degraded }` and the entry carries the cap, so `peek` serves it
for `min(ttl, cap)`. The cap is not zero ("don't store"): a token that permanently
cannot list `/groups` would then refetch the organizations and roles on every query.
The operator's Retry drops a degraded lookup set early (`forget_failed_lookups`); nothing
else does.
`lookups()` is degraded when locations or groups fell back, `fleet_devices()` when the
health feed failed; the current-patch families have no optional part and always store
clean (`Fetched::complete`).

The cap backs off (`degraded_cap`: 1, 2, 4, 8 … minutes, still bounded by the caller's
TTL). A flat one-minute cap applies to the *whole* entry, so a health feed the token can
never read threw away the entire device inventory every minute and re-paged it with the
next query. The streak is read off the entry a store displaces, so a clean fetch, an
invalidation (which empties the slot) or a tenant change starts it over. Caching the
health feed in its own slot would also have fixed it, but would split one invalidation
(after a reboot) into two and add a fifth slot; the backoff is one field on the entry.

A value displaced from a slot (by `invalidate` or by a store) is dropped after the slot
lock is released, not under it. The slots hold whole-fleet `Vec`s, and freeing six
figures of rows under a `std` mutex on an async worker stalls every other reader of the
slot for the length of the free. `clear_last_result` and `store_last_result_if_current`
do the same for the result slot.

This was written out four times: lookups, the device inventory, and the two
current-patch families. Prose did not keep the copies in step. `lookups_epoch`'s own
field comment read "Mirrors `devices_epoch`/`current_epoch`, which the lookups cache
was missing" — the epoch check was absent there until someone noticed, and the gate
was never added at all, so concurrent callers on a cold cache each paged the reference
lists independently. Both are now structural: a fifth cache cannot be declared without
the protocol, because the protocol *is* the type.

`AppState` went from 18 hand-managed synchronization primitives (8 `std` mutexes,
3 `tokio` mutexes, 6 `AtomicU64`, 1 `AtomicBool`) to 8 plus four `TenantCache`
fields. It has since grown back to 10 (4 `std` mutexes, 1 `tokio` mutex, 4 `AtomicU64`,
1 `AtomicBool`) — the settings writer lock and the result cache's `result_epoch` among
them — beside the same four `TenantCache`s.

**`last_result` deliberately stays outside it.** Its protocol is *generation*-gated,
not TTL-gated: `begin_query` issues a `QueryToken` claimed before any fetch and
redeemed at the store, so a superseded result is dropped by ordering rather than by
age. It also carries the sort/group memos, which are derived from exactly those rows.
Forcing it into `TenantCache` would mean a TTL it does not have and a value type that
is really a small state machine — see the sections above.

## The cache is the single source of truth for export, the report, and paging

`query_patches` caches the full `QueryResult` in `AppState.last_result` (a `Mutex`) on success
and returns only a lightweight `QuerySummary` (first page of rows + `rows_total` + the
reboot-device subset + compliance + the compact dashboard/failure aggregates) over IPC — a 10k+
row fleet is never serialized wholesale into the WASM webview. The detail table pages the rest on
demand via `get_patch_rows(offset, limit)`, which slices the same cache; `export_patches_xlsx`
**and** `export_report_html` read it too. So the cache is the single source of truth for export,
the HTML report, **and** row paging: any of them with no prior successful query = empty. Don't add
a second source of truth for the rows.

## Tenant-keyed, method-gated access

`last_result` is **private** and stamped with the tenant
(`Mutex<Option<CachedResult>>` — the `TenantKey`, an `Arc<QueryResult>` and the sort/group
memos; `TenantKey` = instance URL + client id). Never touch
it directly — write via `state.store_last_result_if_current(token, result)` and read via
`state.with_current_result(|r| …)`, which compare the stamp at read time, so a result from a
different tenant reads as a miss. The whole-fleet input caches (devices/current/lookups) carry the
same stamp. This makes the `clear_lookups_cache` / `clear_last_result` calls (sign-out, instance
change) belt-and-suspenders for correctness — a forgotten one can't leak a prior tenant's rows;
they remain only to reclaim memory promptly and to wipe rows on an explicit same-tenant sign-out.

## The write is generation- and tenant-gated

`query_patches` claims a `QueryToken` via `state.begin_query()` **before** any fetch and redeems
it at the store. Two things ride on that ordering. Overlapping queries (an auto-refresh tick
during a manual Run) are ordered by *start*, not by completion, so the run the frontend renders is
the run whose rows are cached — otherwise the visible table and the rows behind paging/export come
from different queries. And the tenant stamp is taken from the token, i.e. the tenant the query
was *fetched* under; a whole-fleet fetch runs for minutes, so stamping at write time could file
the old tenant's rows under the new one — the one way the tenant check can be *wrong* rather than
merely miss. A superseded or tenant-drifted result is dropped, not stored.

## The four drop reasons are distinct, and the caller must treat them differently

`store_last_result_if_current` returns a `StoreOutcome`, not a bool: `Stored`, or one of
`Superseded`, `TenantChanged`, `SessionCleared` and `Poisoned`. `Superseded` is invisible to
the operator and the frontend already discards the response itself (`run_query` compares
`query_seq` after the await and drops a superseded one, while still clearing its own busy flag),
so the summary is still returned. `TenantChanged` and `Poisoned` are **errors**:
`commands::patches::summary_for` refuses to hand back a renderable summary, because the frontend's
guard can arrive too late — `clear_session()` bumps `query_seq` only once the session-ending
command replies, and the query's reply can land first, so returning the summary painted the
previous tenant's rows over the new tenant's empty cache while paging and export read the miss.
The rule: return a summary only when the rows behind it are readable.

`SessionCleared` covers what the tenant stamp cannot: a sign-out, sign-in or re-authorization
while a query is in flight leaves the tenant unchanged, but the rows belong to the session that
just ended. `QueryToken` carries the `result_epoch` sampled at `begin_query`;
`clear_last_result` bumps it *before* it empties the slot, and the store re-reads it under the
slot lock — the same bump-then-clear the `TenantCache` epochs use, so either interleaving loses
the write. `summary_for` makes it an error ("The session ended while this query was running"),
like `TenantChanged`.

## A cancelled query is dropped, not stored

A whole-fleet fetch runs for minutes and there used to be no way out of one but waiting.
`cancel_query` calls `AppState::cancel_queries`, which records the newest generation started so far
in a `watch`; each `query_patches` races its two working awaits (the fetch-and-assemble, then the
diff) against `AppState::query_cancelled(&token)` through `unless_cancelled`. When the cancel wins
the work is **dropped where it stands**, which is the whole mechanism: a fetch in flight is a
future holding its requests, so they are aborted; a whole-fleet leg that had already finished stays
cached; one cut short stores nothing, and its slot's single-flight gate is released for the next
caller. The query ends with `ERR_CANCELLED` before it reaches its token, so nothing is stored,
written to the run history or persisted. The cancel names the generations it covers rather than
flipping a flag, so one pressed as a query finishes cannot reach the next query, and a `watch`
means one that lands before the query starts watching is still seen
(`a_cancel_covers_the_queries_already_started_and_none_started_after`,
`a_cancelled_query_drops_its_work_and_says_so_by_code`).

## A tenant switch, a sign-out, a sign-in and a re-authorization all clear the frontend

`save_settings` reports `tenant_changed` on its `SettingsView` (both halves of the tenant key —
instance *and* client id), and `apply_settings_view` calls `clear_session()` and resets the
org/location/role/group scope ids (they belong to the previous tenant's lookups). `clear_session` drops
everything `commands::auth::clear_session_state` drops backend-side — the result, the job list and
any pending confirmation — and the sign-in, sign-out and Re-authorize handlers call it too.
Without it the previous session's rows stayed rendered against a cache that had already been
dropped: Next page came back blank under "Rows 101–200 of N" and Export said "Run a query before
exporting" beside a visible table — the same divergence one layer up.

`clear_session` also moves `session.epoch`, and every lookup-like load — the four
`load_lookups` lists, `load_scripts` and `refresh_jobs` — captures it before its await and drops
a reply whose epoch moved (`util::outlived_session`, the same shape as `is_superseded`). Those
replies used to land unconditionally, so one in flight at a sign-out or tenant switch repainted
the previous tenant's org, role, group and script pickers after the clear, and an old org id then
scoped the new tenant's query. The picked library script id and its parameters are cleared too:
script ids are per tenant, so a carried id ran nothing or another tenant's script by the same
number, and the script list goes with them. A sign-in that reuses the saved grant and a
re-authorization keep the session signed in, so the auth effects that load lookups and scripts
on a transition may already have fired; they call `clear_session_and_reload`, which reloads the
lookups that were in flight and the script list when actions are available.

Locations are derived client-side. `load_lookups` keeps the full list (`all_locations`, each
entry with its `organization_id`), and `load_locations` derives the picker's list for the org
scope with `util::scope_locations` / `locations_for` — the backend `list_locations` rule (empty
scope = every location; under a selection a location with no org is excluded) — and prunes the
selection in the same synchronous call. It used to re-invoke `list_locations(orgs)` per org
toggle: an IPC round trip with no supersede guard, whose replies could apply out of order, and
whose await let `drill_to_org` run its query before the prune, so another org's location stayed
in the drilled query and it came back empty.

## Paging commands return empty on a miss, never an error

The three paging commands all return empty on a cache miss. A miss is a normal transient (tenant
switch, sign-out, superseded query); the frontend already renders its own empty state from the
absent result. `get_reboot_devices` (a page of the needs-reboot devices past the first, which the
summary carries) does too. `selection_status` (the post-refresh selection prune's read,
`rows::selection_status`) follows the same rule, with one distinction the caller needs: an empty
*reply* is a miss, so the prune keeps the whole selection; an answer with `in_scope: false` is a
device the result no longer lists, so its ticks go. It takes each selected device's ticked keys
(`rows::write_selection_key`, the frontend's `util::patch_key`, held together by the IPC fixture)
and answers only which are still listed plus the offline and reboot flags — it replaced
`get_device_rows`, which shipped up to a thousand full rows per selected device on every
auto-refresh tick for the prune to compare. A call past `MAX_SELECTION_PROBES` devices or
`MAX_SELECTION_KEYS` keys is refused, never truncated: a partial answer would read as "gone".

`device_detail` (the device drill-down) follows the same rule: `None` on a miss, which the dialog
renders as "not in the current results". It is a read over a handle (`current_result_handle`), its
row scan runs on `spawn_blocking`, it caps the rows at the paging limit and reports the total, and
it is never memoized or cached itself — the frontend reloads an open drill-down whenever a new
result lands, and a stamp (`QueryState.drill_seq`) drops a response that a newer click or reload
has overtaken.

`get_patch_rows` also takes an optional `sort` (`rows::RowSort`), applied through the memoized
order described below — the cached rows themselves are never reordered; their canonical
severity/org/device order feeds the export and the summary's inline first page.

## Both derived views are memoized inside the cache slot

`CachedResult` carries `groups: Option<(GroupBy, …)>` **and** `sorted: Option<(RowSort,
Arc<Vec<u32>>)>`. `rows::sort_order` builds an index permutation; `rows::page_rows` slices it (or
the cache order when `None`, so an unsorted fleet never materializes an identity permutation).
Paging a sorted view once re-sorted every cached row on **every page request**, under the lock the
export also takes. Both memos live *inside* the slot, so replacing or clearing the result drops
them in the same operation and there is no second staleness protocol to get wrong.

**The memo is read and written under the lock, but built outside it.** `AppState::sort_memo` /
`group_memo` return a `Memo { result, memo }` — an `Arc` handle plus the memo if one exists — for
two refcount bumps under the mutex. On a miss the command builds the order or grouping on
`spawn_blocking` over that handle and offers it back via `store_sort_memo` / `store_group_memo`,
which keep it **only if `Arc::ptr_eq` says the slot still holds the same result** (a query can
land, or a sign-out clear the slot, mid-build; a permutation over the old rows would page the new
ones in a meaningless order). The first version built the memo inside the lock, from an `async`
command with no `.await`: the first sorted page of a six-figure fleet ran the whole sweep on a
tokio worker holding the mutex every paging command and the export take. `get_patch_group_members`
scans every row for its key, so it too runs on a handle in `spawn_blocking`; so does
`selection_status`, one scan for every device it is asked about.

## Grouping is backend-side too

The Patches tab's *By device* / *By patch* / *By product* modes go through `get_patch_groups` (headers + total,
`rows::build_groups` memoized, then `rows::slice_groups`) and `get_patch_group_members` (one group's rows, `rows::group_member_page`).
The frontend only ever holds one page, so it cannot group a fleet it has never seen — never
regroup `page_rows` client-side. Device groups order by severity → org → device, as the flat view
does; patch and product groups by whether they fix an exploited vulnerability, then their worst
severity, then affected devices, so a Critical update on one server is not buried under a
Moderate one on fifty ([exploits.md](./exploits.md#exploited-sorts-first-where-triage-happens)). Group headers carry **no**
members: a by-patch group can span the whole fleet, so members load on expand, capped at
`GROUP_MEMBER_LIMIT`. `rows::group_key` is the
identity the frontend echoes back, so no per-request state is kept backend-side and a stale key
matches nothing. `demo.rs` mirrors `group_key`/`build_groups` by hand for the browser demo — keep
the two in step.

### *By product* folds versions, and falls back to the patch key

NinjaOne's third-party feed folds the version into the title and has no product-name field, so
by patch every Chrome build was its own group. `DeviceSoftwarePatch.productIdentifier` (a uuid
shared by every version) is now bound on `Patch` and interned onto `PatchRow`, and
`GroupBy::Product` keys a software row with one by it: `SOFTWARE␟<id>`, **two** fields where a
patch key has three, so `GroupKeyMatcher` tells them apart by shape and neither can pass for the
other. Every other row — every OS patch, and a software record missing its identifier — keeps its
exact by-patch key, and under product mode a row that *has* a product never matches a patch key,
so members still partition the rows. The label is derived (`rows::product_display_name`): each
member title loses one trailing version token (`strip_version_token` — starts with a digit, holds
a `.`, only `[A-Za-z0-9.-_+]`, so "Office 2016" stays whole) and the most common result wins,
ties broken case-insensitively so the label does not depend on row order; the sublabel counts the
versions. The demo carries a copy of both helpers (`util::product_display_name`), pinned by the
regenerated `web-rs/tests/backend-grouping.json` (`byProduct`, `keysByProduct`).

Rows whose patch record carried no `deviceId` get `PatchRow.device_id = rows::ORPHAN_DEVICE_ID`
(0 — NinjaOne ids start at 1). They still share one *By device* bucket, but its `device_id` is
`None`, so it offers nothing to dispatch against, and neither `build_groups` nor `build_failures`
counts the sentinel as a device: it used to be one phantom machine in every patch group and failure
count its records touched, and a device group whose `device_id` was `Some(0)`.

## Compact aggregates ride in the summary, not the rows

Fleet-wide distributions the frontend charts/failure tab need — `failures` (FAILED-install
rollup, `build_failures`), `severity_by_org` (`build_severity_by_org`), `age_buckets`
(`build_age_buckets`), `worst_devices`/`offline_backlog` (`build_device_backlogs`),
`time_to_install` (`build_time_to_install`), `approvals` (`build_approval_backlog`), plus the
`sla_policy` they were aged under — are computed backend-side in `rows/` and carried on **both**
`QueryResult` (cached; the HTML report reads it) and `QuerySummary` (IPC; the dashboard reads it).
They're bounded (one entry per failing patch / per org / 5 buckets / 25 devices), so they ship
whole rather than paged — except the lists that are one entry per *device*, which are capped on
the summary with their totals kept while the cached result keeps every one for the exports:
`approvals.stuck_devices` (`ApprovalBacklog::capped(STUCK_DEVICES_SUMMARY_CAP)`, oldest first),
each failure group's `device_names` and `device_ids` (`FailureGroup::with_names_capped(FAILURE_NAMES_SUMMARY_CAP)`,
with the distinct `failing_devices` counted alongside, since capped lists can no longer be), and
the needs-reboot devices: `reboot_devices` is the Needs Reboot tab's first page and
`reboot_devices_total` the count, the rest read a page at a time through `get_reboot_devices`
(`util::reboot_page_source`). Shipped whole, the reboot list was 4.9 MB of a 5.1 MB summary at
10,000 reboot-pending devices, on every query and auto-refresh tick.
Add such a field in lockstep: `QueryResult` + `QuerySummary` + clone in `QuerySummary::from_result`
+ the `web-rs/src/types.rs` mirror + the demo's `assemble`, then regenerate
`web-rs/tests/backend-ipc.json` with the field filled — `types::tests` decodes the summary through
the mirror, so the backend `QuerySummary` ⇄ frontend `QueryResult` (`web-rs/src/types.rs`) shapes
cannot drift apart unnoticed. See
[frontend.md](./frontend.md#ipc-shapes-are-pinned-by-a-backend-generated-fixture).

The documented exceptions are `QueryScope` and `instance`, which live on `QueryResult` only —
export provenance the frontend already has — see
[compliance.md](./compliance.md#both-exports-state-the-facets-from-rowsqueryscope).

**The summary is not held back for the saves.** A stored run leaves two writes behind it — its
snapshot (the next run's changes baseline) and its first-seen observations — and they used to be
awaited before `query_patches` returned. They now take their place in `AppState::persist`
(`PersistGate`, a fair `tokio` mutex) and land after the reply; the next query waits for the gate
before it reads the ledger or the baseline, and so does quitting. See
[compliance.md](./compliance.md#changes-since-the-previous-comparable-run).

`changes` (`changes::RunChanges`) rides the same way, but is filled *after* `assemble_result`:
it needs the previous run's snapshot, so `query_patches` loads it on a blocking thread between
the join and the summary — from the file, or from the snapshot this process wrote last when the
scope is the same (the auto-refresh case), which skips the read and the parse. Its lists are capped at `CHANGE_LIST_LIMIT` so it stays
compact — see [compliance.md](./compliance.md#changes-since-the-previous-comparable-run).

## Whole-fleet prefetch + client-side scoping

The device inventory and current patches (OS + 3rd-party) are fetched **whole-fleet** (no `df`;
the third-party feed as location slices that must add up to it, see
[api-client.md](./api-client.md#a-long-patch-feed-is-paged-in-location-slices-that-must-add-up-to-it))
and cached in `AppState` (`fleet_devices_cache`, `DEVICE_TTL` ~15 min since devices change rarely;
the current patches in `fleet_current_os` / `fleet_current_sw`, refreshed on `force_refresh` or
past `CURRENT_PATCHES_TTL`). `run_query` then scopes them to the selected identity facets
(org/location/role/group/class) **client-side** via `PreparedFilter::device_allowed` — so changing
org/location/role/type/severity re-filters the cache with **no** round trip. A device group is the
exception: its membership is one small read per selected group per query (see
[filter.md](./filter.md#device-groups-are-read-per-query-and-fail-closed)). This is why
`query_patches` takes the cached devices/current as *futures* (concurrent cold fetch) and why there
is no separate per-query device-filter fetch.

### A scoped query with no fresh fleet copy fetches only its scope

The prefetch makes a re-filter free, but it also made every query pay for the fleet: one
organization's pending patches cost a page-through of every organization's, on a cold start and
again on every auto-refresh tick (a forced tick's TTL is `FORCE_MIN_INTERVAL`, so the whole-fleet
copy is stale for it by construction). `AppState::current_family` therefore reads in this order:

1. a **fresh whole-fleet copy** answers every scope, so it is used whenever there is one — a
   re-filter over a warm fleet still costs nothing;
2. without one, a query with an identity scope (`FilterParams::identity_scope`: organization,
   location, role — the facets `/queries/*` honors in `df`) fetches **that scope** and keeps it in
   the family's scoped slot (`scoped_current_{os,sw}`, a `TenantCache<ScopedPatches>` keyed by the
   scope: another scope's copy is dropped, never served);
3. an unscoped query fetches the fleet, as before.

The clause is the one the install history has always sent (`patch_filter`) and carries the same
guarantee: it is a saving, never the boundary. `assemble_result` scopes the rows client-side
whichever slot they came from, so a clause NinjaOne drops costs a larger download, not a wider
result. A scoped third-party fetch is still sliced by location (the slices are the scope ANDed
with a `loc` clause over the scope's own locations, held to the scoped feed's size).

Three things that assumed "the cached feed is the fleet" know the difference:

- **The first-seen ledger** is told (`CurrentPatches::{os,sw}_scoped` → `FeedObservation::scoped`)
  and prunes only the devices a scoped feed lists — see
  [compliance.md](./compliance.md#this-app-keeps-its-own-first-seen-record).
- **The Apply-all preview** reads a scoped copy only for targets its scope names
  (`cached_current_patches`) — see [actions.md](./actions.md).
- **`invalidate_current_patches`** clears the scoped slots with the fleet's.

What is given up: changing from one scope to another on a cold cache is now a (small) fetch
instead of free, and a session that only ever runs scoped queries never warms the fleet copy.

### The inventory is warmed at sign-in

Every query needs the device inventory, whatever its scope or patch type, and it is the one
`after`-paged whole-fleet fetch — 500 devices a request, in sequence. Nothing used to ask for it
until the first Run, so the first query of a session waited on all of it. The frontend now calls
`prewarm_fleet` as the session becomes signed in (the same transition that loads the lookups, and
again after `clear_session_and_reload`); the command just awaits `fleet_devices_with_time`, so a Run
that arrives meanwhile joins the fetch at the single-flight gate. Only the inventory is warmed: which
patch feed is wanted depends on the query, and paging a six-figure feed nobody asks for is a cost,
not a saving. A failed warm-up is logged at `debug` and swallowed — the first query fetches again
and reports it.

### The inventory waits only so long for the health feed

`/queries/device-health` is read beside the inventory (`AppState::fetch_inventory`) for each device's
reboot reason and vulnerability counts. It is optional, but the two were joined, so a health feed
that paged slowly held back the inventory and, behind it, every query. Once the inventory is in, the
feed now gets `HEALTH_GRACE` (15 s) more. Past that it is dropped and treated exactly like a failed
read: a warning, the entry stored as degraded, and the next try after `degraded_cap`'s backoff. An
inventory that fails ends the fetch at once, whatever the health feed is doing
(`a_slow_health_feed_costs_the_reboot_reasons_not_the_wait`).

What is given up: a tenant whose health feed always needs more than the grace never shows its reboot
reasons or vulnerability counts, and re-reads the inventory on the degraded backoff rather than
every `DEVICE_TTL`. A late answer is not patched into the cached inventory, and the feed gets no slot
of its own, for the reason [above](#one-cache-protocol-one-type): it would split one invalidation
into two.

### The two current-patch families are cached separately, and only the requested one is fetched

`fleet_current_patches` takes `include_os` / `include_sw` straight from the query's `PatchType`; a
family that wasn't asked for is neither fetched nor returned (`run_query` discards it anyway).
They are separate slots because the families are wildly asymmetric — a whole-fleet third-party
feed runs to six figures and is usually the largest fetch in the query, so fetching it for an `Os`
query cost ~80 serial cursor pages of data that was then dropped, *and* made it the critical path
(an OS-only query took about as long as an ALL query). Widening `Os` → `All` still reuses whatever
is warm. Don't merge them back into one pair.

### The stores are epoch-gated, and the fetches are single-flight

A whole-fleet fetch runs for minutes, so a mutating action's `invalidate_current_patches()`
routinely lands while one is in flight. An unconditional store lets the in-flight fetch write its
pre-action rows straight back with `CURRENT_PATCHES_TTL` restarted on them — the tenant stamp
cannot catch this, it is the same tenant. Each slot's epoch is sampled on entry to
`get_or_fetch` and re-read **under the slot lock** at the store; the invalidators bump the epoch
*before* clearing the slot, so the two orderings both lose the write. Separately, each cache has a
`tokio::Mutex` fetch gate (mirroring `AuthState::refresh_lock`) with a re-check after acquiring:
on a cold cache two callers would otherwise page the entire inventory / third-party feed
independently. Per family, so an OS-only query never waits on an in-flight third-party fetch.

The frontend no longer overlaps queries with each other (`run_decision` in
`web-rs/src/app/util/query.rs` refuses a silent auto-refresh tick and queues a manual Run while
one is in flight), so the overlap these gates meet in practice is a query against `plan_action`
(which reads `fleet_devices`; `cached_current_patches` only peeks and never takes the gate). The
query generation gate stays as the
backend's own defence against a stale or hand-built frontend.

The job poller invalidates **at most once per tick**, however many mutating kinds settle in it —
every bump makes a whole-fleet fetch in flight discard its rows. It is deliberately not debounced
across ticks, and there is no "mark stale without bumping the epoch": a fetch started before a
settle must never store.

### `force_refresh`

`force_refresh` (camelCase `forceRefresh`, the auto-refresh tick / manual ↻) trades
`CURRENT_PATCHES_TTL` for `FORCE_MIN_INTERVAL` to pull fresh patch state mid-patching; a normal
Run query leaves it false. The floor is enforced **backend-side on purpose**: the frontend cadence
is a hint, and unbounded `force` makes the whole cache decorative on the one path that runs
unattended for hours. The frontend also skips a tick while `document.hidden`
(`api::document_hidden`).

`force` does **not** reach the device inventory, which keeps its `DEVICE_TTL`: honoring it would
re-page the whole inventory (and the health feed) on every auto-refresh tick, roughly doubling the
unattended path's cost for the two fields that move mid-patching (Needs Reboot, offline). What
the label says is honest instead: `data_fetched_at` is the oldest of the fetched patch families'
times **and** the inventory's (`AppState::fleet_devices_with_time`), so after ↻ it still names an
inventory fetched up to fifteen minutes earlier rather than claiming the refresh time.

### Install history is not prefetched

Install history is fetched fresh per query, scoped server-side by `patch_filter` +
status-pushed-down (too large to cache), and a long pull is paged in slices of the query's own
locations, like the third-party feed. The summary carries `data_fetched_at` (when the oldest
cached input — a patch family or the device inventory — was fetched, distinct from
`generated_at`) for the UI's "patch data as of …" label. The
whole-fleet caches are tenant-scoped, so `clear_lookups_cache` drops them too.

The pull runs in the same `join!` as the cache legs, which all finish even when one fails so the
caches are warm for the retry. The uncached legs (install history, device-group members) do the
opposite: they abort when a devices, current-patch or lookup leg fails, because the query is
already lost and minutes of sequential paging would only hold its error back. A `watch` flag
carries the failure, so a leg that starts waiting after it was raised still sees it; the error
surfaced is still the cache leg's.

### Scoping borrows, never clones

`assemble_result` filters the cached `Arc`s into one `Vec<rows::PatchRecord>` — a borrowed view
per scoped record (the `&Patch`, its parsed severity, its pending verdict and its effective first
seen), OS first — and the rollups (`build_device_summaries`, `build_compliance`,
`build_compliance_by_os`, `build_severity_by_org`, `build_age_buckets`, `build_device_backlogs`,
`build_approval_backlog`) plus `PatchSource.records` all take `&[PatchRecord]`. A whole-fleet
third-party feed runs to six figures and each `Patch` owns **five** `Option<String>`s, so cloning
the scoped subset costs millions of allocations per query for data the cache already owns and
outlives. Keep new rollups on `&[PatchRecord]`; don't reintroduce an owned `Vec<Patch>` to make a
signature more convenient, and don't read `Patch::collected_at` for an age — the view's
`first_seen` is the one detection time and its `sla_basis()` the one SLA clock.
