---
paths:
  - "src-tauri/src/api/**"
---

# NinjaOne API client

- **Every call goes through `NinjaApiClient`** (`get_paginated` / `request_raw`); retry is the
  pure `retry_for`; paginated bodies parse once via `parse_page` + `PagedRow`. A new endpoint is
  a method on `NinjaApiClient` (`api/<domain>.rs`) using `get_paginated` / `request_raw` — never
  a second reqwest/cursor loop. → `docs/design/api-client.md`
- **An unpaged row list (`/jobs`, `/activities`) decodes through `get_decoded` + `lenient_rows`:
  typed rows, off the runtime, a malformed entry dropped — never a `Value` tree. A 2xx body that
  is not JSON is an error quoting `truncate_body` of it (only a bare token is kept, for
  `script/run`), never a whole-body `Value::String`.** Tests:
  `a_body_not_labelled_json_is_json_a_token_or_an_error`, `only_a_list_of_jobs_is_read`.
  → `docs/design/api-client.md#paginated-bodies-and-row-lists-are-deserialized-straight-into-t-everything-else-goes-through-value`
- **Both pagination branches require forward progress, measured against the *whole* cursor** —
  (`name` is a stable handle; the position rides in `offset`). **A stall is an error, not a short
  read; an unreadable cursor is an error, not end-of-pages; transport (a body cut off included)
  and 5xx retries are `Idempotent`-only, through `fetch` under one `MAX_RETRIES` (a cursor page is
  `CursorPage`); connect retries are never `ActOnce`. A blank 2xx body is `Null` whatever its
  label.** Test: `an_idempotent_read_cut_off_in_flight_is_retried`.
  → `docs/design/api-client.md#both-pagination-branches-require-forward-progress--and-neither-may-stop-quietly`
- **A cursor page lost to a timeout or 5xx under an announced `count` is re-read once (at most
  `PAGE_REREADS` per fetch), and a scan that re-read stands only if it ends at exactly its
  count. Otherwise — an empty page or empty body short of the count, a `400` on a cursor page
  (`CursorRefused`), an unreadable 2xx (cut off or not JSON; a whole body that is not a page is a
  `MalformedPage` and fails at once), a failed re-read, a re-read scan off its count, no count to
  check — the scan restarts without a cursor under the shared `SCAN_RESTARTS` budget, then an
  error. Never re-send a cursor without that count check;
  a terminal cursor short of the count is otherwise a warning.** NinjaOne's normal end is a
  non-empty last page.
  → `docs/design/api-client.md#a-lost-cursor-page-is-re-read-against-the-count-or-the-scan-restarts`
- **A page request that ends in a 429 (by status, never message text) is asked for again, at most
  `RATE_LIMIT_RETRIES` per fetch, on the client-wide pause alone. It is not a re-read or a page: no
  `PAGE_REREADS`, `SCAN_RESTARTS` or `MAX_PAGES` spent, no rows dropped — but a refused re-read
  stays one.** Tests: `a_run_of_429s_keeps_the_pages_already_paged`,
  `a_429_on_a_re_read_keeps_it_a_re_read`.
  → `docs/design/api-client.md#a-rate-limited-page-is-asked-for-again-and-keeps-the-scan`
- **A cursor page gets `CURSOR_PAGE_TIMEOUT` (100 s, under the cursor's 120 s `expires`) in place
  of the client's 45 s; every other request keeps the client's.** Test:
  `a_cursor_page_outlasts_the_client_timeout`.
  → `docs/design/api-client.md#a-cursor-page-waits-longer-than-any-other-request`
- **A long patch feed (third-party current, both install histories) is paged as location slices
  (`paged_in_slices`) only if the slices' one-row `feed_size`s, and then their paged rows, sum to
  exactly the whole feed's; any mismatch pages it whole. The feed's size picks the slice count
  (`SLICE_POLICY`; a short feed is paged whole) and the `SlicePlan` comes from what is cached,
  however stale (`AppState::slice_plan_in_hand`) — never from a fetch the feed waits on — and is
  built for the scope the feed's `df` names. A server-announced `count` never sizes an
  allocation.** Never trust a `df` slice unverified — NinjaOne drops an unhonored clause silently.
  Test: `a_scoped_slice_plan_names_only_the_scopes_locations`.
  → `docs/design/api-client.md#a-long-patch-feed-is-paged-in-location-slices-that-must-add-up-to-it`
- **A 429 extends the client-wide `paused_until` (shared by every clone, never shortened) and
  every attempt waits it out first, then sleeps its own `rate_limit_jitter()` before re-sending;
  `backoff` is jittered too; `Retry-After` is read as seconds or an HTTP-date, capped at
  `MAX_RETRY_AFTER_SECS`.** Test: `requests_the_pause_releases_do_not_all_send_at_once`.
  → `docs/design/api-client.md#a-429-pauses-the-whole-client-and-each-attempts-token-is-bound-to-the-urls-tenant`
- **Each attempt's token is bound to the URL's tenant (`access_token_for(&tenant_stamp)`); a moved
  tenant aborts with `TenantMoved` — no retry, no token invalidation.**
  → `docs/design/api-client.md#a-429-pauses-the-whole-client-and-each-attempts-token-is-bound-to-the-urls-tenant`
- **reqwest has `default-features = false`; keep `gzip`, `http2`, `system-proxy`, `charset`. Its
  TLS is `rustls-no-provider` with aws-lc-rs installed once by `run()` (`install_crypto_provider`) —
  never build a client before it. The updater plugin has no TLS feature of its own and borrows
  this one: `cargo tree -e normal -i ring` stays empty.**
  → `docs/design/api-client.md#reqwests-default-features-are-off-so-every-one-it-drops-must-be-re-added-explicitly`
- **Verify endpoint shapes/params/enums against the spec, never from memory:**
  `docs/api/ninjaone-surface.md` is the committed digest; the weekly `ninjaone-contract` CI job
  fails when the vendor's spec moves. A fixture must emit the vendor's keys, not the ones the
  code hopes for: build a `DeviceSoftwarePatch` with `model::software_patch_json` (it has **no**
  `kbNumber`).