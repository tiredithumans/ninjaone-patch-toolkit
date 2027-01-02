---
paths:
  - "web-rs/**"
---

# Frontend (Leptos 0.8 CSR, wasm32)

- **Server deps never enter `web-rs`.** Logic both crates need goes in `web-rs/src/shared.rs`, which
  the backend compiles through `#[path]`: `std` only, plain values, no type of either crate.
  → `docs/design/frontend.md#wasm-gating`
- **CSP governs the webview only; NinjaOne hosts need no `connect-src` change.** The updater is
  backend egress too. → `docs/design/frontend.md#csp-governs-the-webview-not-backend-egress`
- **The webview capability is event listen/unlisten and its own zoom only** (`capabilities/default.json`, not
  `core:default`); a new `window.__TAURI__` API call adds its exact permission there.
  → `docs/design/frontend.md#the-webviews-capability-grants-only-event-listening`
- **Non-trivial logic does not belong in a `#[component]` body or in `state.rs`** — put it in
  the `util` module as a free function and test it there.
  → `docs/design/frontend.md#non-trivial-logic-does-not-belong-in-a-component-body`
- **A dialog calls `modal::focus_trap()` in the closure that creates it**, per instance.
  → `docs/design/frontend.md#frontend-reactivity-is-closure-based-leptos-csr`
- **Patch facets (Status, Severity, Search, First seen, Install history) render only in
  `PatchFilterBar`, on Patches and Failures; auto-refresh re-runs `applied_args`, never the live
  controls.** → `docs/design/frontend.md#operator-ux`
- **A load that fails says so where its result would be, with a Retry (`controls::LoadFailed`);
  a toast alone leaves an empty list that reads as "there is nothing".** A group load that answers
  no rows is a failure (`util::MemberLoad`), and a command must return the error, not an empty
  list, for the view to know. Tests: `a_group_load_with_no_rows_is_a_failure_not_an_empty_group`,
  `an_unreadable_log_is_an_error_not_an_empty_history`. The wiring in the views is not tested.
  → `docs/design/frontend.md#operator-ux`
- **"Clear stored secret" sends the saved settings (`util::clear_secret_args`), never the form.**
  Tests: `clearing_the_secret_sends_the_saved_settings_and_nothing_else`,
  `only_save_sends_the_settings_form`.
- **Outside `settings.rs`, read `settings.saved_actions`, never the form draft `f_actions`** —
  the draft keeps unsaved edits after Close.
- **A definition or explanation in a `title` also carries `data-help`** (`help_tip::HelpTerm`, or a
  span inside a button), or a keyboard and a touch screen cannot read it.
  → `docs/design/frontend.md#operator-ux`
- **An error shows once, where it can be acted on**; toast one only when it has no place of its own.
  → `docs/design/frontend.md#operator-ux`
- **The idle action bar is as tall as the bar with a selection** (`.action-bar--idle`), or the first
  tick moves the table under the pointer. → `docs/design/frontend.md#operator-ux`
- **A menu or popover is never `aria-modal`** (`menu::MenuButton`, `dismiss_on_outside`): that
  attribute holds auto-refresh and silences the shortcuts. → `docs/design/frontend.md#operator-ux`
- **A `query.members` entry is replaced with a fresh `Arc`, never mutated in place** — open
  groups detect change by `Arc::ptr_eq` (`util::member_entry_changed`).
  → `docs/design/frontend.md#frontend-reactivity-is-closure-based-leptos-csr`
- **Every Jobs column that can change after dispatch is part of `util::job_row_key`** — the
  keyed `<For>` builds a row's cells once per key. Test: `job_row_key_moves_with_every_mutable_column`.
  → `docs/design/frontend.md#frontend-reactivity-is-closure-based-leptos-csr`
- **View prefs live in `localStorage` (`api::ui_pref_str`; may throw); no shortcut reaches a
  mutating action; a view link carries no selection or credential.**
  → `docs/design/frontend.md#operator-ux`
- **`api::is_tauri()` gates every backend touch; `demo.rs` is the only sample-data source and
  demo mode is web-only.** Never set `public_url` in `Trunk.toml`.
  → `docs/design/frontend.md#demo-mode--browserpages-guard`
- **IPC arg keys equal the Rust handler's parameter names, camelCase** (mirrored here in
  `api.rs`/`types.rs`); see `.claude/rules/ipc-contract.md`.
- **A compliance-related table header renders from a `util::column_help` array through
  `HelpHeaderRow`** (tooltip definition, dotted underline); a measuring header without a
  definition fails `every_header_is_defined_or_an_identity_column`.
  → `docs/design/compliance.md#every-figure-says-what-it-means-in-the-same-words-everywhere`
