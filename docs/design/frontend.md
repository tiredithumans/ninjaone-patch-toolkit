# Frontend, IPC boundary, and the testing rule

Contract lines: [AGENTS.md → Domain rules](../../AGENTS.md#domain-rules--read-the-file-before-you-change-the-domain).
Code: `src-tauri/src/lib.rs`, `src-tauri/src/commands/`, `src-tauri/src/error.rs`,
`web-rs/src/api.rs`, `web-rs/src/types.rs`, `web-rs/src/app/`, `web-rs/src/demo.rs`,
`src-tauri/tauri.conf.json`.

## Tauri commands

`#[tauri::command] fn` → `State<'_, AppState>` first → `Result<T, UiError>`. `UiError`
serializes to `{ message }`, which the frontend renders in a toast (map errors with
`.map_err(UiError::from)`). An error the frontend must *branch* on adds a `code` with
`UiError::coded(error::ERR_*, …)`, mirrored as a `types.rs` constant. Its wrapper is declared
`coded` in `ipc!` and returns `api::IpcError { message, code }`. Never match on message text.
The codes today are `ERR_PARTIAL_DISPATCH` (see [actions.md](./actions.md)), `ERR_TENANT_CHANGED` (a settings save that failed after switching tenants, so the frontend clears the previous tenant's view as on success), and the four failure causes below. Must be in `generate_handler![]` **and** have an `invoke(...)`
wrapper in `web-rs/src/api.rs`.

**An API failure carries its cause.** `From<anyhow::Error> for UiError` asks `api::failure_code`,
which reads the error's *type* — a refused response is an `api::HttpFailure` with its status, a
lost cursor page a `CursorReplayUnsafe`, an unanswered request a `reqwest::Error` in the chain —
and attaches `ERR_NETWORK`, `ERR_RATE_LIMITED`, `ERR_SERVER` or `ERR_ACCESS` when it is one of
those; the message is unchanged. `query_patches` is a `coded` wrapper so the results banner can
lead with the cause in the operator's terms (`util::failure_cause`,
`util::query_error_banner`), keep the raw message — a method, a URL and a status, which used to be
all it said — under **Details**, and offer **Retry** (and **Sign in again** when access was
refused). A failure with no such cause (a filter NinjaOne rejected, an expired sign-in, whose messages
are already written for the operator) is quoted as before, and a failed *page* of a good result
offers no Retry. The backend's list (`error::QUERY_ERROR_CODES`) rides in the IPC fixture's
`enums.queryErrorCode`, and `the_mirrored_enums_spell_exactly_the_backends_variants` holds the
frontend's constants and wording to it.

**`async` is the default, not a requirement.** A handler that only reads or writes in-process
state and never `.await`s anything — `list_jobs`, `clear_jobs`, `get_settings`,
`get_reboot_devices`, `list_node_classes` — is a plain `pub fn`. Making one
`async` to satisfy the shape buys nothing; making a handler that *does* I/O synchronous blocks a
runtime worker (see [concurrency.md](./concurrency.md)). The contract that always holds is the
argument order, the `Result<T, UiError>` return, and the two registrations.

**A mutating handler must call `require_actions_enabled`** — see
[actions.md](./actions.md) and the test
`every_mutating_command_checks_that_actions_are_enabled`.

## IPC arg shape — keys match Rust fn parameter names (camelCase)

The frontend wrapper builds an arg object whose keys equal the handler's parameter names. A
handler taking `args: PatchQueryArgs` is invoked with `{ args: {...} }`; one taking `org_id: i64`
is invoked with `{ orgId: ... }`. Arg structs use `#[serde(rename_all = "camelCase")]`. Renaming
a parameter is a wire-format change — update both sides.

The `ipc!` macro in `web-rs/src/api.rs` makes both hold by construction: `ipc!(name(arg: T, …)
-> Ret)` generates the camelCase arg struct and the `invoke` call, so the arg keys equal the
wrapper's parameter names and the command string equals the wrapper's name. A wrapper
deliberately named differently spells the target out:
`ipc!(export_patches as "export_patches_xlsx", () -> Option<String>)`.

Args are serialized with `serde_wasm_bindgen::Serializer::json_compatible()`. The default
serializer turns a `HashMap` into a JS `Map`, which Tauri's IPC flattens to `{}` — that is how
`ActionRequest.device_targets` arrived empty. `args_of` returns a `Result`, so a serialization
failure is reported rather than sent as `undefined`.

## camelCase ↔ snake_case across IPC

Backend arg/result structs sent to/from the frontend carry `#[serde(rename_all = "camelCase")]`;
`web-rs/src/types.rs` mirrors them. NinjaOne API JSON (e.g. `systemName`, `nodeClass`) is
deserialized inside the backend models — that's separate from the IPC wire format.

## IPC shapes are pinned by a backend-generated fixture

The mirrors in `types.rs` are hand-maintained, and the compiler sees each crate alone. The guard
used to be backend tests asserting hand-typed key lists on serialized JSON; none decoded anything
through the frontend's types, so a `String` → number change, an enum spelling or a rename the
mirror hid with `#[serde(default)]` passed CI and surfaced as a "decode <cmd>" toast — and for the
two progress events, whose listeners dropped an undecodable payload, as nothing at all.

Now the backend emits its real output for every shape the frontend decodes:
`fixtures::ipc_fixture_is_current` (`src-tauri/src/fixtures.rs`) builds a query result through the
same `rows` builders `query_patches` uses, plus the action, settings, diagnostics, lookup and
update shapes and both events, and writes `web-rs/tests/backend-ipc.json` keyed by command / event
name, with an `enums` section listing every `ActionKind` and `JobState` spelling. It fails when the
committed copy is stale, exactly like the grouping fixture (`assert_fixture_current`, shared). On
the other side, `web-rs/src/types/tests.rs` decodes each entry through the type its `ipc!` wrapper
returns, re-serializes it (the decode-only mirrors derive `Serialize` under `cfg(test)`) and
requires every key the mirror writes to be one the backend sent with the same value — the check
that catches a renamed field a default would otherwise paper over. Both sides keep a table of
entries, and the frontend test fails unless they name the same ones.

What keeps it deterministic and useful: every clock read is `FIXTURE_NOW`; ids, tokens and
versions are literals (never `CARGO_PKG_VERSION`); inputs avoid hash-ordered ties; and
`assert_every_field_is_exercised` fails if any field of any shape is only ever `null` or `[]`, since
an always-empty field is a nested shape nothing decodes. Regenerate both fixtures with
`just fixtures`; the diff is the wire change to review. A wrapper added to `api.rs` must appear
in the decode table or in its `NOT_DECODED` list with the reason (`()`, a path, or a type another
command already covers) — `every_ipc_wrapper_is_decoded_or_listed` reads `api.rs` and fails
otherwise, so the rule is not left to review.

Three gaps remain. A backend `T` → `Option<T>` change regenerates an identical file while every
sample is `Some`, so a field made optional needs a `None` sample too. The mirror side of that is
not guarded either: a mirror that tightens `Option<T>` to `T` still decodes every `Some` sample,
so the fixture should carry a `None` wherever the backend can send one. And the test decodes with
`serde_json` where the app uses `serde_wasm_bindgen`; they differ only for integers above 2^53
(none here come near) and integral floats, where the host test is the stricter one. Request
payloads (frontend → backend: `PatchQueryArgs`, `ActionRequest`, `SaveSettingsArgs`) are not
covered — the `ipc!` macro pins only their top-level argument keys.

Event listeners share `api::subscribe`, which logs an undecodable payload with
`leptos::logging::warn!` rather than dropping it — not a toast, since events stream.

## WASM gating

`web-rs` compiles to `wasm32-unknown-unknown` and is a **separate crate**. Server deps (tokio,
reqwest, keyring, rust_xlsxwriter) belong in `src-tauri` only — never pull them into `web-rs`.
There is no shared crate, and each crate has its own types.

Logic that must read the same in both goes in `web-rs/src/shared.rs`, which `src-tauri` compiles too
through `#[path]` in `rows/mod.rs`: the compliance sentences, percentage and count formatting, the
product-name rule, the median. It uses `std` only and takes plain values, never a type of either
crate, and each crate keeps thin adapters over its own types. It sits under `web-rs/` because Trunk
watches that folder and the Pages demo deploys on changes to it. Its unit tests are the backend's
(`rows/tests.rs`). Logic that reads a crate's own types, such as the demo's row sort, is still written
twice and held together by a fixture.

## CSP governs the webview, not backend egress

`connect-src` in `tauri.conf.json` is `'self' ipc: http://ipc.localhost` — the webview only talks
to the backend over IPC. **All** NinjaOne HTTP happens in the Rust backend (reqwest), so adding a
new NinjaOne region/host needs **no** CSP change. Don't add `connect-src` entries for backend
calls.

The directives `default-src` does not cover are spelled out: `object-src 'none'`, `base-uri
'self'`, `form-action 'none'`, `frame-src 'none'` (not `frame-ancestors`, which a CSP in a `<meta>`
ignores with a console warning, and nothing can frame the app's window). Nothing in the UI
renders HTML from data (no `inner_html`; every API string reaches a text node or an attribute), and
`script-src` without `'unsafe-inline'` keeps an injected `<script>` from running and reaching
`window.__TAURI__` — but an injected `<form>` or `<base>` could still navigate the window to a page
that only *looks* like this app. The one form (the CVE search) prevents its default submit, so
`form-action 'none'` costs nothing.

## The webview's capability grants only event listening

`src-tauri/capabilities/default.json` grants `core:event:allow-listen` / `allow-unlisten` (the
`api::subscribe` listeners), `core:webview:allow-internal-toggle-devtools` (the devtools
shortcut's injected script) and `core:webview:allow-set-webview-zoom` (the injected script behind
`zoomHotkeysEnabled`, which sizes the page with Ctrl/⌘ and `+`, `-` or `0`) — not `core:default`, which also let any script in the webview move,
resize, close or retitle windows, read app/path metadata and emit events as the app. The frontend
calls only `core.invoke` and `event.listen`; app commands registered through
`generate_handler!` need no permission while the app defines no app manifest. The window is shown
from Rust (`lib.rs` setup), and the save dialog and the updater run in Rust too. A frontend call
to any other `window.__TAURI__` API fails until its permission is added here; `tauri-build`
validates every identifier at compile time.

## Auto-update

`commands::update::{check_for_update, install_update}` wrap `tauri-plugin-updater`; the
frontend's `UpdateSplash` shows the release notes (changelog) and the install relaunches the app.
Both requests carry a timeout (`CHECK_TIMEOUT`, `DOWNLOAD_TIMEOUT`): the plugin sets none, and the
splash cannot be dismissed mid-install, so a stalled download used to hold the app.
The updater fetches the signed `latest.json` from the GitHub releases endpoint
(`tauri.conf.json` → `plugins.updater`) — **backend egress, not subject to the CSP**. The launch
check is gated by the `auto_check_updates` setting. Packaging and signing:
[ci.md](./ci.md#auto-update-packaging).

**The launch check opens nothing.** It sets `UpdateState::available`, which draws an "Update
available" badge in the top bar (`header::UpdateBadge`); the splash opens when the badge is
clicked, or at once from Settings' "Check for updates", which was asked for by hand. It used to
open the splash itself — a modal over a window the operator had opened to patch something.
`UpdateState::update` still means "the splash is open" (auto-refresh holds on it and Settings'
Escape defers to it), so "Later" and Escape clear only that and the badge stays for the session.

## Frontend reactivity is closure-based (Leptos CSR)

`{move || sig.get()}` to track, `.get()` / `.with()` to read; state is `RwSignal<T>`. CSS is
plain global `web-rs/styles.css`.

**A dialog calls `modal::focus_trap()` in the closure that creates it.** `role="dialog"
aria-modal="true"` moves nothing by itself: focus stays on the opener under the overlay, so Tab
walks the covered page and Space re-invokes `open_plan` behind the dialog. The trap focuses the
container (`tabindex="-1"`, `node_ref`) on mount, wraps Tab at either end, and returns focus to
the opener in `on_cleanup` — which is why it must be created *per dialog instance* (inside the
`pending.map(...)` / `info.map(...)` closure), not once per component. `web-sys` is listed in
`web-rs/Cargo.toml` only to enable the DOM features this needs.

The corollary: the closure that creates the dialog must re-run only when a *new* dialog opens.
The device drill-down (`tables/device.rs`) keys that closure on a `Memo` of the open device id, and
renders its loading/loaded body in a nested closure — if the loaded detail arriving (or a refresh
reloading it) re-ran the outer closure, the new trap would record the outgoing dialog as its
opener and return focus to a detached node on close. Escape closes it; it has no action buttons
(dispatch stays on the one `ActionBar`).

**A table re-renders only the rows whose data changed.** Leptos rebuilds a re-run list in
place, so focus already survived a full re-render; the cost is the clone and the diff of every
row on every tick, which grows with open groups and batch size. An open group's body reads its
own `query.members` slot through a `Memo` compared by `Arc::ptr_eq`
(`util::member_entry_changed`), so a slot is always replaced with a fresh `Arc` and never
mutated in place — an in-place edit would never be seen. The Jobs table is a keyed `<For>`
that builds a row's cells once per `util::job_row_key`, so every column that can change after
dispatch (status, exit code, duration, correlators, retryability) must be in that key or the
row keeps showing the old value. The header checkboxes read `(all, some)` from one `Memo` over
nested `.with` reads (`util::rows_selection_state`), never a clone of the rows.

**An async response applies only if its request is still current.** Every page, group-header and
group-member fetch is stamped (`QueryState.view_seq`, `members_gen`) and dropped on arrival if a
newer request, a regroup, or a re-query has moved the stamp. Without it a slow sort overwrote a
newer one, and a late member fetch ticked the previous result's rows into the new selection. A
silent refresh keeps the open groups open on their old member `Arc`s (marked
`stale_members`, bumping `members_gen`); once the new header page lands, a group it no longer
lists closes and each one still listed is refetched, its slot replaced in place
(`util::settle_open_groups`) — every tick used to collapse them all and flash "Loading…". A group
stays marked stale until its own refetch lands, so ticking its header in between loads it instead of
selecting rows the new result may not hold. A
manual run starts collapsed. What a landed run does to the view — page, sort, which collection
to fetch, what to keep — is `util::run_plan`'s decision, so it is host-tested. The selection is
cleared only by a run of a *different* query (`util::same_query`); a manual ↻ Refresh, or Run with
the controls untouched, prunes it like a silent refresh, so a second dispatch (Software after OS)
can still go out from the same selection after refreshing in between. A manual run that
finds another in flight is queued (`util::queue_run`), never silently dropped.

## Demo mode + browser/Pages guard

The same frontend serves two contexts. Inside Tauri it talks to the backend over IPC; in a plain
browser (the GitHub Pages live demo) there is **no** backend. `api::is_tauri()` (checks
`window.__TAURI__`) gates this: `invoke` and `on_query_progress` no-op outside Tauri so an
undefined global never throws, and `App` startup branches — under Tauri it runs the
auth/lookups/settings flow; in a browser it sets `web_mode` and calls `enter_demo()`.

`web-rs/src/demo.rs` is the **only** source of sample data — pure builders (no `js_sys`/IPC), so
they host-test via `just web-test`. `enter_demo()` seeds the org/role/OS-type lookup dropdowns
from the sample and flags `demo`, but leaves the results **empty** ("Run a query to list
patches") until the user presses **Run query** — exactly like the real app. **Run query** routes
to `run_demo_query` → `demo::filtered_result(...)`, which mirrors the backend's *display*
filtering (identity/class/text facets + date windows) over the sample rows so the demo's controls
actually filter — Compliance/Reboot stay representative (narrowed only by org; the reboot list and
the device drill-down share `demo::sample_device_summary`, so their counts agree). Demo mode is
**web-only**: there is no "load sample data" affordance and the desktop release never enters it
(no auto-load → `demo` stays false and the normal auth path runs). That holds by construction:
every read goes through `SessionState::is_demo`, which is `!api::is_desktop_build() && demo`, and
`enter_demo` returns early in a desktop build — `is_desktop_build` is const, so the desktop bundle's
demo branches fold away and no runtime flag can bring sample data up. `web_mode` also disables the
backend-only actions (sign-in, **export**).

The Pages build (`just web-build-pages`, `.github/workflows/pages.yml`) sets the subpath base
href via `--public-url` — **never** put `public_url` in `Trunk.toml`, or Tauri's relative-dist
webview breaks. Pages deploys only from `main`; backend features (queries, export, auth) are
desktop-only and intentionally inert in the hosted demo.

## Non-trivial logic does not belong in a `#[component]` body

The frontend's `just web-test` covers only the JS-free **pure helpers** (run on the host target;
the wasm build excludes the `#[cfg(test)]` module), plus the demo's and the IPC mirrors' checks
against the backend-generated fixtures above. Components and `js_sys`-backed helpers aren't
unit-tested, so `verify` still leans on `web-clippy` (which type-checks the wasm target first) for the rest of the frontend. A
`#[component]` can only be compile-checked, so arithmetic written inline inside one is unreachable
by any test.

Put such logic in the `util` module (`web-rs/src/app/util/`) as a free function and test it
there. The same rule covers `state.rs` and the `impl AppState` files under `state/` (one per
concern: `query`, `view`, `selection`, `actions`, `lookups`, `presets`), which are not component
files and have no test module — anything in them worth asserting moves to `util` rather than
staying unreachable. What lives in
`util` for this reason:

- `filter_params` (the `FilterParams` mapping behind *every* query, lifted out of
  `FilterState::current_filter`).
- `parse_clamped` / `parse_optional_id` (the settings number fields — `<input type="number">`
  treats `min`/`max` as advisory, so the clamp is the real guard).
- `action_disabled_reason` / `selection_summary`.
- The dispatch guardrails in `util/guardrails.rs`: the maintenance-window editor's time/day
  helpers and `window_summary`, `window_override_offered`, `dry_run_disabled_reason` /
  `dry_run_caveat`, and the Apply-all preview lines.
- The pieces of `state.rs` that decide *what happens*: `run_decision` (the Run guard chain, whose
  **order** is load-bearing — demo before auth, busy before both), `next_query_seq`/`is_superseded`
  (the overlapping-run stamp), and `apply_row_selection` (the selection model — a device enters
  with its first ticked row and leaves with its last, and ticking one row must not tick the
  device's others).
- `date_to_epoch` / `epoch_to_date` — plain civil-date arithmetic rather than `js_sys::Date`, so
  they host-test, and `demo.rs` shares them instead of keeping a second copy.
- The Needs Reboot tab's device selection (`apply_device_selection`,
  `prune_device_level_selection`, `build_device_action_request`, `source_disabled_reason`) and
  the Jobs tab's retry (`retry_blocked_reason`, `retry_request`, `retryable_batches`).
- The pager (`page_count`/`clamp_page`/`page_bounds`/`pager_summary`/`prev_page`/`next_page`),
  the group-header count, the confirm-dialog gate
  (`needs_typed_confirmation`/`can_confirm_action`) and when it closes (`RunPhase`/`run_failure`). The pager arithmetic once caused a "98% of
  groups unreachable" bug while sitting inline in `tables.rs`.
- The operator-UX rules below: `refresh_hold`/`advance_refresh`/`countdown_label`,
  `shortcut_for`/`is_text_entry`, the `columns` helpers, `encode_view`/`decode_view`, `Theme`.
  These newer files carry their own `#[cfg(test)] mod tests` rather than growing `tests.rs`.

## Operator UX

**The shell.** The results fill the window: one top bar (`header.rs`: Run query, the data's age —
"Data as of …", with the result's generation time and the last run's duration in the Refresh
tooltip — Refresh, auto-refresh, the Export / account / ⋯ menus), then the scope bar, then the
results panel, whose tab panel takes the remaining height (`main.shell`, flex) and whose main
table scrolls inside it under a sticky header (`.table-wrap--fill`). It used to be four stacked
panels that pushed the first row below the fold of the default 1360×1000 window. Below 641px the
page keeps the plain document flow. Rarely used controls live in menus (`menu::MenuButton`):
a disclosure, never `aria-modal` — that attribute is what holds auto-refresh and silences the
shortcuts (`modal::any_modal_open`), and an open Export menu is reason for neither. A menu and a
scope picker close on a press outside them or on Escape (`menu::dismiss_on_outside`, a window
listener: macOS's WebKit view does not focus a clicked button, so focus loss cannot be the
signal). What must stay visible does not go in a menu: the copied view code and a pending
cross-instance view render as notices under the bar (`controls::ViewNotices`). **Settings is a
dialog** (focus trap, Escape — unless the update splash is open over it — and Close, which keeps
what was typed until Save, as hiding the old inline panel did), rendered at App level before the
update splash so "Check for updates" stacks above it. Its head — the title, links to its four
sections (`settings::SettingsJumps`, scrolling buttons like the Compliance tab's) and Close — stays
put while the form, about two windows tall, scrolls under it, as Save does at the other end.
Before the first sign-in the results panel
says what to do (`util::onboarding`): it waits for the saved settings to load, because the form
starts on defaults and deciding earlier flashed "Connect to NinjaOne" on every launch.

**A running query.** The top bar keeps its one line ("Running… 12s · loaded 49,200 records") and
the progress line under it, and gains **Cancel**. With no result on screen yet — the first query of
a session, the longest one — the tab panel itself shows the query (`tables/placeholder.rs`
`NoResult`): one line per feed that has reported, its records in and, where NinjaOne announced the
feed's size, how much of it that is, with Cancel beside them. Those panels used to go on saying
"Run a query…" under a query that was already running. The backend's `query:progress` events
carry the cursor's announced `count` as `total` (the device inventory announces none);
`util::progress_lines` lists the feeds and `util::progress_fraction` drives the bar — measured
against the announced sizes when any feed has one, and only otherwise the old guess from the
previous run's duration, which was wrong whenever the scope or the cache state differed and absent
on a session's first run. Cancel calls `cancel_query`; the backend drops the fetch and the pending
`query_patches` comes back with `ERR_CANCELLED`, which is what clears the busy state
(`util::query_was_cancelled`: a toast, no error banner, the result on screen untouched, a queued
run dropped with it). See
[query-cache.md](./query-cache.md#a-cancelled-query-is-dropped-not-stored).

**The device drill-down opens the console.** "Open in NinjaOne ↗" in the dialog's header calls
`open_device_in_ninjaone`, which builds `{instance}/#/deviceDashboard/{id}/overview` backend-side
from the saved instance (an origin, per `settings::instance_url_problem`) and the device id, and
launches the default browser on a blocking thread, as the sign-in does — the webview's capability
stays event-only, and nothing the frontend sends becomes part of the address but a number. Desktop
only; the web demo has no instance.

Per-machine view conveniences — none of them configuration, so none go through
`settings.json` (see `api::ui_pref_str`) — and the rules each one keeps.

**Auto-refresh countdown.** A one-second ticker (`AppState::tick_auto_refresh`) advances a
wall-clock countdown (`util::advance_refresh`; ticks are throttled in the background, so counting
them drifts). `util::refresh_hold` decides, in this order, why it waits: the operator's **Pause**,
an action being sent (its confirmation has closed by then, so "a dialog is open" would be false),
an open dialog (any `aria-modal` element, Settings included through its own signal so the label
reacts at once; the action confirmation counts from the click, while its plan is still in flight —
`util::confirmation_holds`), a hidden window, a run in flight. A run restarts the full cadence, so a manual Run also pushes the next automatic one out.
A refresh already in flight when the confirmation opens still lands; its selection prune (and
its toast) waits until the dialog closes and the batch has been sent (`util::prune_timing`), so
rows never untick under a dialog that lists them. The confirmation itself closes when sending
starts, so the operator can use the app meanwhile
([actions.md](./actions.md#the-write-path-device-actions)). Toasts sit above a dialog's overlay: a
batch can fail while Settings is open. **View jobs** on one closes Settings too, or the tab would
change unseen behind it (`UiState::view_jobs`). The start of sending is announced once, by an always-mounted
status region that holds only the total (`actions::SendingAnnouncer`); the visible counters are not live
regions, or a screen reader would read out every device.
**A selection is deliberately not a hold**: a refresh already prunes the selection to rows still
listed, and after a dispatch the selection is still there exactly while the operator watches the
patches land — pausing on it would switch the cadence off when it is most wanted. Picking a
cadence lifts a pause.

**Keyboard shortcuts.** `util::shortcut_for` is the whole key map and `SHORTCUT_HELP` the help
dialog/README table (`every_documented_key_is_bound`). It stands down while typing
(`util::is_text_entry` — a focused checkbox is *not* typing, since focus stays on it after ticking
a row), under any modal, on auto-repeat and with Ctrl/Alt/Meta (Shift is allowed: `?` is
Shift+/). **No key reaches a mutating action, an export or sign-out**; `r` runs the (read-only)
query, `/` focuses Search (switching to Patches from a tab without the patch filter bar), and
`[`/`]` page the Patches table through the same `go_to_patches_page` as the pager. The help dialog
switches them off (`npt.shortcuts`, `util::shortcuts_on`): speech input and a stray key type single
letters, and WCAG 2.1.4 asks for a way out. Escape is not one of them and always works.

**The actions are one Tab from the last ticked row.** The bar is above the table, so from the
fortieth row it was forty rows of Shift+Tab away. The box ticked last (`ActionState::last_ticked`) is
followed by "Go to the actions" (`actions::SkipToActions`), seen only while it has the focus; it
moves to the bar's first action that can be pressed.

**A definition opens on focus and on a tap, not only on hover.** `title` reaches a mouse alone. An
element with `data-help` — a dotted term, an "exploited" chip — also shows its text in one box over
the page (`help_tip::HelpTip`, mounted once; position in `util::help_tip_style`): on keyboard focus,
on a touch, or on a press of a button that is there only to explain itself. Escape, a scroll or the
next focus closes it. A term inside a sorting header stays a `<span>`, since the button around it
takes the focus; anywhere else it is a `HelpTerm` button. Both carry `aria-description`.

**An error is said once, where it can be acted on.** A failed query, page or group load shows in the
banner over the results (an always-mounted `role="alert"`), a failed sign-in on the sign-in card and
a failed save in the Settings footer, each beside the button that tries again. They used to be
toasted as well, which said the same line twice and covered the pager; a toast is for a failure
with no place of its own.

**A load that failed says so in place.** A toast fades, and what it left behind read as an answer:
a patch group whose rows did not load said "No patches here." under a header still counting them,
an unreadable audit log said "No dispatches recorded on this install yet.", and a script library or
filter list that failed was an empty picker. Each now shows `controls::LoadFailed` where the rows
or options would be, with the reason and a Retry (for the scope bar's lists the reason is the
tooltip, since several can fail at once); the lists that load in the background keep their toast as
well. The backend has to return the failure for that: `read_action_audit` is an error when the live
file cannot be read, and `list_locations` / `list_device_groups` are when their fetch fell back to
an empty list, though a query still runs without it. Read as "this tenant has none", an empty
location list also dropped the locations already picked and widened the next run. A 403 on `/groups`
stays an empty list: that token may not list them, and it would be reported at every sign-in. The
scope bar's Retry calls `forget_failed_lookups` first, because the cache serves a failed set for a
minute or more. Retry removes its own button, so it moves focus to the dialog or tab panel around it;
focus left on the page is outside a dialog's Tab trap. A group's slot holds the outcome (`util::MemberLoad`), and an answer with no rows is
a failure there: a group is listed because it has rows, so the backend no longer holds that result
(`a_group_load_with_no_rows_is_a_failure_not_an_empty_group`). A failed audit reload keeps the
records already on screen under the error. An empty Patches table names every filter the run was
made with (`util::no_match_note`), not three guesses at which to widen.

**"Clear stored secret" changes only the secret.** A save carries the whole form, so it sends the
settings as saved (`util::clear_secret_args`, read back from the backend first) and leaves the form's
unsaved edits where they were. It used to send the form: a half-typed instance URL or an unsaved
"Enable patch actions" went live under a toast that named only the secret.

**Remembered view, tab badges.** The results tab and the Patches view mode are remembered per
machine (`npt.tab`, `npt.view.patches` via `util::tab_from_pref` / `group_by_from_pref`; anything
unreadable is Patches / flat). Each tab carries a count of what is waiting there
(`util::tab_badge`): Patches its rows, Failures and Needs Reboot only when non-zero — a
pending-only query never looked for failures, so "0" would claim more than it knows — and Jobs
what is still in flight. The empty Failures tab offers "Include failed installs and run" when the
query never asked for them. "Changes since …" is one strip: the three counts open their lists
below it, and an ⓘ at its end opens the caveats. Those were printed under it on every run, a
second line above every table; closed, they are still the ⓘ's tooltip and still in the
accessibility tree (`sr-only`), and an unmeasured count reads "—", never 0. With no baseline
there are no counts to qualify, so the one sentence saying so takes their place on the strip.

**What sits above the Patches table.** Four rows, each one line in the default window: the tabs,
the patch filter row, the changes strip and the action bar. The Patches tab's view controls
(view mode, column chooser, CVE search) are `PatchFilterBar`'s `children` and end the filter row
— they are not filters, and no patch facet is passed that way; they used to share a toolbar row
of their own with the pager. The pager sits under the table (`.patches-footer`); below 1200px,
where the view controls already wrap under the filters with room to spare, it joins them
instead (`.patch-filter-bar__pager`, the same `Pager` drawn twice and one hidden) so the footer
does not cost the table a row. The **action bar is idle until something is ticked**
(`.action-bar--idle`): the hint (`util::action_bar_hint`, naming what a selection reaches from
that tab) and the run options. The action groups stay mounted but unseen, out of the tab order and
the accessibility tree — `RunOptions` must not remount (see [actions.md](./actions.md)) and the
first tick should only reveal buttons, not build them. They keep their place (`visibility:
hidden`), so the bar is as tall idle as with a selection. Taken out of the layout, the bar was one
line until the first tick, which then moved the table 43–51px under the pointer about to tick the
next row. For the same reason the summary and "Apply selected" have set widths, and the options come
before the groups. Below 1024px, which only a zoomed window or the demo reaches, the groups stack
several lines deep, so there they do leave the layout.

**Client-sorted tables.** Failures, the Compliance tables (organizations, by OS, worst devices,
offline, stuck approvals) and both Jobs tables hold their rows whole, so their headers sort in
the frontend (`util::ColumnSort`, `util::sort_by_column`, one `*_sort_value` per table in
`util/table_sort.rs`; `every_header_sorts_or_is_listed_as_unsortable`). The cycle is the Patches
table's — ascending, descending, off — and off is the backend's own order; the sort is stable and
a blank is last in either direction. A Compliance header keeps its definition
(`HelpHeaderRow`'s optional `sort`); the fleet-total footer is never sorted. The Patches table
and Needs Reboot are paged from the backend's cache and sort there. Needs Reboot uses the same
headers and `ColumnSort`: a clicked column names a `RebootSortKey` by position
(`util::reboot_sort_request`; the key list rides in the IPC fixture, in order) and
`get_reboot_devices` sorts every flagged device before it pages (`rows::reboot_page`). A sorted
view is fetched throughout — the summary's first page is the first hundred of the *unsorted*
order — unless the summary carries the whole list (demo mode, a small fleet), which is sorted
where it is by the same comparator (`util::reboot_sort_value`, `util::reboot_page_source`). A new
order starts from page one.

**Shift-click.** In the flat Patches table and on Needs Reboot, Shift-clicking a row's box ticks
or clears every row from the last one clicked to it (`util::shift_click_range`), through the
same selection helpers as any tick, so a row that cannot be selected stays out. The anchor is
the row's identity, not its index, and is looked up on the page on screen: one left on another
page matches nothing and the click is an ordinary one. Group members take no anchor — a range
across two groups' lists would tick rows never seen together.

**Compliance is one page with jump links.** Read for a report, it is wanted in one scroll, so it
stays one page; a strip of section links (`SectionJumps`, buttons calling `scroll_into_view` —
an `href="#…"` would overwrite the web demo's view code in the URL fragment) reaches each part.
The Within SLA % cell draws its band-coloured bar (`.pct-bar__fill.bar-*`, held to `PCT_BANDS` by
`the_within_sla_bands_match_their_colours`) instead of a bar chart above each table repeating the
column, and the severity and age charts share a row. The definitions stay in "How these numbers
are calculated"; above it only the SLA windows and the scope note (which every surface prints)
remain.

**Filters.** Two bars, placed where they act. The **scope bar** under the top bar holds the device
scope and the patch Type — every tab honours them — as compact pickers (`filters::Picker`, generic
over `util::Named`, so the id-keyed lookups and the value/label choices share one control). The
**patch filter bar** (`PatchFilterBar`: Status, Severity, Search, First seen, Install history)
renders only at the top of the Patches and Failures tabs, outside their result guards so it works
before the first run and after an empty one. It used to be one panel above every tab whose lower
half vanished on Compliance and Needs Reboot. What each tab reflects and which filters reach it is
the tab summary's tooltip (`util::tab_scope`, also read to screen readers); it was a three-line
banner at the top of every tab. The last status cannot be unticked, so "Select at
least one status" is never raised from a tab that does not show the control; Compliance's First
seen → installed section, the one fleet-tab figure the patch filters reach, names the ones it was
measured under. Nothing applies a filter edit until a run, and **"● Filters changed"** says so:
it compares the controls with the query on screen (`QueryState::applied_args`,
`util::filters_changed` — on what the query does, so tick order and an install window with no
install status picked are not changes) and runs on click. **Auto-refresh re-runs that applied
query**, not the controls: an edit not yet applied would otherwise land on the next tick, re-scoping
the results — and the selection kept across a refresh — behind the operator's back. A manual Run
or ↻ Refresh applies the controls.

**Column chooser.** Stored as the set of *hidden* column ids (`util::column_id`, a slug of the
header label), so a column another build adds is visible by default and an id this build does not
know is kept and ignored. A machine that never stored a choice hides Location and Role
(`util::DEFAULT_HIDDEN_COLUMNS`): all twelve overflowed the default window and clipped Installed,
and both are in the device drill-down. In a window under 1200px it hides Organization too, which cut
patch names to two or three words there; the default follows the window as it is resized
(`refit_patch_columns`), and a stored choice stands at any width. A stored empty list (everything shown) sticks; an
unreadable value still shows every column. Long patch names clamp to two lines (`.clamp-2` on an
inner span — `-webkit-box` on the cell would lose its table-cell layout) with the full name on
hover.

**The default columns fit the default window.** Hiding two columns stopped being enough once the
CVEs column and the row flags arrived: at 1360px the table needed 1454px (1575px on real
timestamps), First seen and Installed were back out of view, and the patch name — the only cell
allowed to wrap — was squeezed to its minimum, which put its flag on a third line (65px rows).
Now every column keeps its natural width and the patch name takes what is left
(`.patches-table td.patch-name { width: 100% }`). What gave way: cell padding (10 → 8px);
Organization, Location, Role and OS, which cut with an ellipsis past 150px and keep the whole
value as a tooltip (`.cell-clip`); the two date columns, which show the day and keep the time as
a tooltip (`util::date_part` — ages are counted in days); and the row flags, which below 1600px
draw a glyph in place of their words (`tables::flag_chip`, `.chip-flag`). The words are hidden
from sight only, never removed, so a screen reader reads the same chip at any width and the
tooltip starts with them; "reboot likely" is dashed, being an estimate where "reboot required",
"reboot possible" and "no reboot" are NinjaOne's own answer. **Every flag has a glyph of its own**,
and `util::flags` is the one list of them: the device's "reboot pending" is a clock (◷), while the ↻
family is what the patch says — the two once shared ↻, so a restart already waiting and one a patch
would cause read the same. Only plain symbols the stock Windows, macOS and Linux fonts draw, never
one an emoji font answers for. Wherever the words are hidden a key under the table spells the glyphs
out (`patches::FlagKey`, `util::flag_key`): only those on the page, and none when there are none. It
is `aria-hidden`, since each chip already reads its words. The hidden words are positioned against their chip
(`position: relative`): left to the page, each one in a row scrolled out of the table still
counted toward the document's height and the window grew a scrollbar. The flag sits beside the
name (`.patch-name__row`), so a row is one line (32px) or two (46px), never three. The grouped
views, the drill-down and wide windows keep the words. Hiding is positional CSS generated per table
(`util::hidden_columns_css`), not a filtered cell list, so adding a column touches only
`PATCH_COLUMNS` and the row markup. Device and Patch are required. Exports ignore it.

**A table wider than its window pins the device and the status.** At 1024×720, the smallest window,
the default columns still overflow, and Status, First seen and Installed used to sit past the right
edge with no sign of it. Device now sticks to the left edge and Status to the right
(`.pin-left` / `.pin-right`, `position: sticky`) and the other columns scroll under them. The pin is
a class on the cells, not a column number, so it survives any choice in the column menu — and that
choice wins: only the default set depends on the window's width. `.patches-table` uses `border-collapse:
separate`, since a collapsed border belongs to the table and does not travel with a pinned cell.
Every `.table-wrap` draws its own scrollbar (`::-webkit-scrollbar`), because macOS hides the system
one until the first scroll. The pinned cells' z-index stays inside the table (`isolation: isolate`
on `.table-wrap`); loose on the page, the Status cells were drawn over a toast and its × button.
`scroll-padding-inline` brings a header tabbed to out from under a pinned column. The line along a pinned column is a scroll-driven animation with
constant keyframes: with nothing to scroll its timeline is inactive and no line shows, so the
default window looks as before; an engine without scroll timelines draws no line and still has the
scrollbar.

**A short window scrolls the page.** At 200% zoom the default window is 680×500 CSS pixels, and the
shell that fills the window left the table no height at all. Under 701px of height the page keeps the
document flow, as a phone's does, the action bar does not stick, and the table is as tall as the
window. The smallest unzoomed window is 720px high, so it never gets this.

**The Jobs tab has one scroller.** Its three tables stack, so the panel scrolls and the tables do not:
a table's own scroll area inside the panel's trapped the wheel. A job's reason wraps under its status
pill and the raw request goes under Details (`util::job_status_text`); on one line it pushed Retry to
x = 1951 in a 1360px window.

**High Contrast.** Windows replaces every background and border colour, so what the app says with one
(the selected tab, view and Type, the bars, the legend swatches) is restated in system colours under
`@media (forced-colors: active)`.

**Narrower than the default window, the bars give their height to the table.** At 1024×720 the top
bar, the tab row and the filter row each wrapped, and four patch rows were left. The "Narrow
windows" section at the end of `styles.css` tightens everything below 1360px without removing a
control: the data's age takes two short lines inside the top bar, which then fits on one until
auto-refresh, a running query or "Update available" adds to it; the tabs
and their summary share a line; the gaps and paddings shrink; the table's text is 12px and its
patch name may narrow to 144px, which is what lets the "exploited" chip clear the pinned Status.
Only the logo and the demo's pill go, the pill because the banner under it says the same. Seven rows
fit in the demo, eight in the desktop app, which has no banner. Below 641px, a width only the web
demo is opened at, a second block packs the same controls onto fewer lines so that the first patch
rows are on the first screen (none were at 480×900); there the menus are drawn beside the title,
above the run controls they follow in tab order. The section is last in the file so
that it wins over the rules it tightens.

**Shareable view links.** `v1.` + base64url of a short JSON object: the preset shape
(`FilterParams`, type, statuses, install window) plus tab, grouping, sort and the instance
**host**. Never the selection, a credential or a client id
(`the_code_carries_no_selection_or_credentials`). The version sits outside the payload so a
future format is refused before parsing; decoding drops unknown statuses/severities/tabs/sort keys,
clamps numbers to what the controls accept, caps text, and `apply_view` prunes org/role/group/class ids
against the loaded lookups (`util::prune_scope_ids` — a saved preset goes through the same prune,
and both toast how many picks were dropped). A code from another host is held behind an **Apply anyway** banner —
its organization ids mean something else there. The web demo keeps the code in the URL fragment
(`history.replaceState`, so Back is not an undo stack of checkboxes) and applies it on load; the
desktop copies a bare code via `navigator.clipboard` — a web API, not a Tauri capability, and not
governed by the CSP — and always leaves it in a read-only field in case the clipboard refuses.

**Themes and motion.** Every colour in `styles.css` is a `:root` token (the dark palette, and the
fallback). A light palette restates *every* token twice — under
`@media (prefers-color-scheme: light)` for System, and under `:root[data-theme="light"]` for an
explicit choice — which `the_light_palette_overrides_every_root_token` enforces; a missed token
leaks a dark pastel onto white. Charts read the same tokens through classes, so they follow.
`prefers-reduced-motion` stops transitions and the indeterminate progress slide.

**Window geometry** (backend, `src-tauri/src/window_state.rs`). Its own `window-state.json`, not a
`Settings` field, so a drag never goes through `AppState::write_settings`. Saved debounced on
move/resize (on a blocking thread) and synchronously on close; restored in `setup` before the
hidden-at-launch window is shown. `window_state::placement` keeps a saved position only when a
grab-able strip of the title bar lands on a current monitor's work area, otherwise lets the OS
place the window, and always fits the size to the monitor.
