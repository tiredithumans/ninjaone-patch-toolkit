---
paths:
  - "src-tauri/src/state/**"
  - "src-tauri/src/commands/patches.rs"
  - "src-tauri/src/rows/groups.rs"
---

# Query cache & result store

- **`AppState.last_result` is the single source of truth for paging, export and the HTML
  report.** Write via `store_last_result_if_current(token, result)`, read via
  `with_current_result` / `current_result_handle` (memos via `sort_memo` / `group_memo` +
  `store_*_memo`); never touch the slot directly. → `docs/design/query-cache.md`
- **Claim the `QueryToken` (`begin_query`) before any fetch and redeem it at the store.** A
  superseded, tenant-drifted or session-cleared result is dropped (the token carries
  `result_epoch`, which `clear_last_result` bumps before clearing). `StoreOutcome::Superseded`
  still returns the summary; `TenantChanged`/`SessionCleared`/`Poisoned` are errors
  (`commands::patches::summary_for`).
  → `docs/design/query-cache.md#the-write-is-generation--and-tenant-gated`
- **Tenant switch, sign-out, sign-in and re-authorize all call `clear_session()`** on the
  frontend and `clear_session_state` on the backend, and every lookup-like reply is dropped when
  the session epoch moved (`util::outlived_session`).
  → `docs/design/query-cache.md#a-tenant-switch-a-sign-out-a-sign-in-and-a-re-authorization-all-clear-the-frontend`
- **Paging/grouping/sorting commands (and `device_detail`) return empty on a cache miss, never
  an error.** Sort/group memos live in `CachedResult` (built on `spawn_blocking`, stored only if
  `Arc::ptr_eq` holds); the cached rows are never reordered. Group headers carry no members;
  never regroup `page_rows` client-side. `demo.rs` mirrors `group_key`, pinned by
  `web-rs/tests/backend-grouping.json`.
  → `docs/design/query-cache.md#paging-commands-return-empty-on-a-miss-never-an-error`
- **Compact aggregates (`failures`, `approvals`, `changes`, `worst_devices`, …) ride on both
  `QueryResult` and `QuerySummary`.** Add one in lockstep with `QuerySummary::from_result`, the
  `types.rs` mirror, the demo's `assemble`, and a filled sample in the regenerated IPC fixture
  (`web-rs/tests/backend-ipc.json`, see `ipc-contract.md`). A list with one entry per *device*
  is capped on the summary with its total kept (`stuck_devices`, failure `device_names`,
  `reboot_devices` — paged via `get_reboot_devices`); never ship one whole.
  → `docs/design/query-cache.md#compact-aggregates-ride-in-the-summary-not-the-rows`
- **Every TTL'd cache slot is a `TenantCache<T>`** — it owns the tenant stamp, TTL,
  single-flight gate (which shares a failed fetch with the callers parked behind it, like a
  success), and the epoch sampled on entry and re-checked at the store. A partial
  (degraded) fetch is capped at `FORCE_MIN_INTERVAL`, doubling per consecutive degraded store
  (`degraded_cap`), never cached for the full TTL on first failure: a fetch
  closure that falls back on an optional sub-feed returns `Fetched { degraded: true, .. }`.
  `LookupSet` also keeps why (`locations_error`, `device_groups_error`), and the pickers' commands
  return it. Tests: `a_failed_optional_list_says_why_unless_groups_are_not_allowed`,
  `a_retry_forgets_failed_lookups_and_keeps_complete_ones`.
  Displaced values are dropped outside the slot lock. Never open-code that protocol for a new
  slot; `last_result` is the one exception and is generation-gated instead.
  → `docs/design/query-cache.md#one-cache-protocol-one-type`
- **A TTL is checked with `Stamp::age` (`state/stamp.rs`), so it must hold on the monotonic and
  the wall clock**, never `Instant::elapsed` alone, which stops while the computer sleeps.
  Test: `an_entry_expires_on_the_wall_clock_after_a_sleep_but_not_on_a_clock_set_back`.
  → `docs/design/query-cache.md#one-cache-protocol-one-type`
- **The device-health feed is optional: once the inventory is in it gets `HEALTH_GRACE` (15 s)
  more, then counts as a failed read (`degraded`), never a longer wait.** Test:
  `a_slow_health_feed_costs_the_reboot_reasons_not_the_wait`.
  → `docs/design/query-cache.md#the-inventory-waits-only-so-long-for-the-health-feed`
- **Devices and current patches are fetched whole-fleet and scoped client-side** via
  `PreparedFilter::device_allowed`; the OS and third-party families are separate cache slots and
  only the requested family is fetched. Stores are epoch-gated and fetches are single-flight per
  family. `force_refresh` is floored backend-side by `FORCE_MIN_INTERVAL`.
  → `docs/design/query-cache.md#whole-fleet-prefetch--client-side-scoping`
- **A query with an identity scope and no fresh whole-fleet copy fetches only that scope**
  (`current_family`, the scoped slots). The `df` is a saving, never the boundary — rows are
  scoped client-side from either slot — and anything that reads the patch caches must know a
  scoped copy is not the fleet: the ledger (`FeedObservation::scoped`), the Apply-all preview
  (`cached_current_patches`'s `in_scope`), `invalidate_current_patches`.
  → `docs/design/query-cache.md#a-scoped-query-with-no-fresh-fleet-copy-fetches-only-its-scope`
- **A cancelled query is dropped where it stands (`unless_cancelled`) and ends with
  `ERR_CANCELLED` before its token: nothing stored, recorded or persisted.** Any new await that
  does a query's work goes through `unless_cancelled`.
  → `docs/design/query-cache.md#a-cancelled-query-is-dropped-not-stored`
- **What a stored query persists (run snapshot, first-seen ledger) is queued on
  `AppState::persist`, never awaited before the reply; whatever reads either waits for
  `PersistGate::settled` first.** Tests: `a_stored_run_returns_before_its_baseline_is_saved_and_the_next_read_waits`,
  `queued_saves_land_in_order_and_a_panic_does_not_wedge_the_gate`.
  → `docs/design/query-cache.md#compact-aggregates-ride-in-the-summary-not-the-rows`
- **The inventory, and only the inventory, is warmed at sign-in** (`prewarm_fleet`, called beside
  `load_lookups`); never warm a patch feed nobody has asked for.
  → `docs/design/query-cache.md#the-inventory-is-warmed-at-sign-in`
- **Device-group scopes are capped at `MAX_GROUPS_PER_QUERY` before the token is claimed**,
  validated against `/groups` and read `GROUP_READ_CONCURRENCY` at a time; the uncached legs
  (group reads, install history) abort when a devices/current/lookups leg fails.
  → `docs/design/filter.md#device-groups-are-read-per-query-and-fail-closed`
- **Scoping borrows, never clones.** Rollups take `&[rows::PatchRecord]`; don't reintroduce an owned
  `Vec<Patch>`. → `docs/design/query-cache.md#scoping-borrows-never-clones`
