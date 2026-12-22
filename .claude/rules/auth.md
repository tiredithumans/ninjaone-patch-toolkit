---
paths:
  - "src-tauri/src/auth.rs"
  - "src-tauri/src/auth/**"
  - "src-tauri/src/commands/auth.rs"
  - "src-tauri/src/settings.rs"
  - "src-tauri/src/commands/settings.rs"
---

# Auth (OAuth2 PKCE, keyring, refresh)

- **Secrets live in the keyring only — never `settings.json`, never a `tracing` event.** The
  access token is in-memory only; `restore_session` silently refreshes from the keyring at launch
  and on `sign_in` (never on `reauthorize`). Every entry opens through `keyring_entry`, which
  makes a Windows credential `Local`, never roaming.
  → `docs/design/auth.md#secrets-discipline--keyring-only-never-settingsjson-never-logs`
- **Sign-out sticks.** `logout` and a completed interactive sign-in bump the session generation;
  `store_tokens` checks tenant + session under `persist_lock`, and so does reading a saved token
  (`load_saved_refresh`); a dead grant deletes only the entry of the tenant it started under. A
  refresh the tenant moved under, in an unbroken session, still errors but saves its rotated token
  under the tenant it started under. Test:
  `a_refresh_that_outlives_a_tenant_switch_saves_the_rotated_token`.
  → `docs/design/auth.md#sign-out-sticks-the-session-generation`
- **Sign-out removes every tenant's saved sign-in.** A refresh token is written only through
  `save_refresh_entry`, which names it in the keyring index first (and writes nothing if it
  cannot); `logout` deletes every indexed entry plus the configured and legacy ones. A tenant
  switch keeps the other tenant's. Test: `signing_out_deletes_every_tenants_saved_sign_in`.
  → `docs/design/auth.md#sign-out-removes-every-tenants-saved-sign-in-the-index`
- **An instance is an origin** (`settings::instance_url_problem`: https or loopback http; no user
  name, query, fragment or path). `save_settings` refuses anything else; a stored value that fails
  it loads as written and is never contacted (`refresh_grant`, `login_pkce`) — never rewrite it.
  → `docs/design/auth.md#the-instance-is-an-origin-and-one-that-is-not-is-never-contacted`
- **PKCE with a loopback redirect on `callback_port`; Native (no secret) and Web (secret)
  clients are both supported.** The callback listener loops over connections. The browser opens
  through `open_browser` (`that_detached` on a blocking thread); its error is logged by kind and
  `url_without_query` only — `open`'s message carries the whole authorize URL. A failed launch ends
  the sign-in at once, except a Windows launcher that ran and exited nonzero (`may_have_opened`).
  Tests: `a_browser_that_cannot_be_opened_ends_the_sign_in_at_once`,
  `a_windows_launcher_that_exits_nonzero_may_have_opened_the_browser`.
  → `docs/design/auth.md#the-browser-launch-neither-holds-a-worker-nor-logs-the-url`
- **Scope is conditional on `settings.actions.enabled` and the refresh grant never re-sends it.**
  `management_grant()` detects a read-only grant; `None` means unknowable, not denied.
  `reauthorize` drops the keyring refresh token first — but only after it holds the login gate
  (`AuthState::reauthorize`), so a second click cannot sign out under a pending consent. Test:
  `a_second_reauthorize_leaves_the_pending_sign_in_alone`.
  → `docs/design/auth.md#scope-is-conditional-and-the-refresh-grant-never-re-sends-it`
- **`store_tokens` assigns in-memory first (session-gated) and downgrades a keyring failure to a
  warning.** `invalidate_access_token(&stale)` no-ops unless the token is still current.
  → `docs/design/auth.md#in-memory-before-keyring-and-only-the-token-that-got-the-401-is-invalidated`
- **The refresh is single-flight under `refresh_lock`, and only `invalid_grant` clears the
  credential** (`refresh_grant_is_dead`). Not "any 4xx": 429 is retry-later. Callers queued
  behind a failure for the same `GrantStamp` — transient from the endpoint, an unreadable token
  body, or a keyring read fault — return it rather than re-POSTing or re-reading.
  → `docs/design/auth.md#the-refresh-is-single-flight-and-only-invalid_grant-clears-the-credential`
- **A refresh outlives its caller**: `token_for` runs the grant on its own task, which owns the
  `refresh_lock` guard, so a dropped request never loses a rotated token. Test:
  `a_refresh_outlives_the_caller_that_started_it`.
  → `docs/design/auth.md#a-refresh-outlives-the-caller-that-started-it`
- **A refresh that fails with one of those shared failures keeps a current token that still works**
  (`keep_current_token`: same `GrantStamp`, more than 30 s left): `refresh_at` moves 30 s on, so
  queued callers get it from the re-check. Never after `invalid_grant` or a 401
  (`invalidate_access_token` voids `expires_at`). Tests:
  `a_failed_refresh_keeps_a_token_that_still_works`, `a_token_that_drew_a_401_is_not_kept`.
  → `docs/design/auth.md#a-refresh-that-fails-early-keeps-the-current-token`
- **A dead grant deletes the keyring entry only while it still holds the refused token**
  (`discard_dead_grant`): a different one was renewed by another copy of the app and is kept as a
  retryable, shared failure; an unreadable entry is left. Test:
  `a_dead_grant_leaves_a_sign_in_another_copy_renewed`.
  → `docs/design/auth.md#the-refresh-is-single-flight-and-only-invalid_grant-clears-the-credential`
- **A client secret the keyring could not read is `ClientSecret::Unreadable`, never "no secret":
  logged, re-read before a refresh (`reload_secret`) or a sign-in, and never sent missing.** Test:
  `a_client_secret_the_keyring_could_not_read_is_read_again_never_sent_missing`.
  → `docs/design/auth.md#pkce-lazy-token-native-or-web-client`
