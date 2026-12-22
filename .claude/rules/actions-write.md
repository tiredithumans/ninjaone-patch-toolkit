---
paths:
  - "src-tauri/src/actions/**"
  - "src-tauri/src/commands/actions/**"
  - "src-tauri/src/api/actions.rs"
  - "src-tauri/src/api/activities.rs"
  - "src-tauri/src/state/jobs.rs"
  - "src-tauri/src/state/dispatching.rs"
  - "src-tauri/src/commands/live_jobs.rs"
  - "web-rs/src/app/actions.rs"
  - "web-rs/src/app/state/actions.rs"
  - "web-rs/src/app/state/selection.rs"
  - "web-rs/src/app/util/guardrails.rs"
  - "web-rs/src/app/util/jobs.rs"
  - "web-rs/src/app/util/live_jobs.rs"
  - "web-rs/src/app/util/run_as.rs"
  - "web-rs/src/app/util/selection.rs"
  - "web-rs/src/app/tables/patches.rs"
  - "web-rs/src/app/tables/reboot.rs"
  - "web-rs/src/app/tables/live_jobs.rs"
  - "web-rs/src/types.rs"
  - "remediation/**"
---

# Device-action write path

Violating these silently widens the blast radius.

**New device action — 4 steps**: the POST in `api/actions.rs` via `post_action`/`post_json`
(`ReplaySafety::ActOnce`); an `ActionKind` variant with correct `is_mutating()` /
`supports_dry_run()`; the dispatch arm in `commands::actions::dispatch::send_action`; the button
in `web-rs/src/app/actions.rs::ACTION_GROUPS` under the heading that names its *mechanism*. Mirror
the variant in `web-rs/src/types.rs::ActionKind`. → `docs/design/actions.md`

- **Every write POST passes `ReplaySafety::ActOnce`**; any ambiguous outcome (timeout, in-flight
  transport error, 5xx, unreadable 2xx) fails with `api::OutcomeUnknown` and becomes
  `JobState::Unknown` via `is_outcome_unknown` (a downcast, never message text) — polled, never
  replayed. → `docs/design/actions.md#replaysafetyactonce-on-every-post`
- **"Apply all" (native endpoint) and "Apply selected" (library script) are different
  `ActionKind`s** under different `ACTION_GROUPS` headings. Don't collapse them. Remediation
  script ids resolve from Settings, never the request; an unset id or an empty target list —
  batch-wide (`plan()`) or for any one device (`build_plan`) — is a blocker. A ticked REJECTED
  patch is a warning, not a blocker. → `docs/design/actions.md#there-is-no-per-kb-apply-endpoint-so-there-are-two-apply-paths-and-the-ui-names-both`
- **Selection is per patch row; dispatch is per device with per-device targets**
  (`util::targets_by_device` → `ActionRequest.device_targets` → `per_device_parameters`). Ticking
  a row must not tick the device's other rows. No batch-wide `targets` field. Needs Reboot has
  its own device selection (`util::device_selection_allows`).
  → `docs/design/actions.md#selection-is-per-patch-row-dispatch-is-per-device-with-per-device-targets`
- **`build_parameters` encodes by kind:** `kbAllowList=` for OS, `productAllowListB64=` for
  software (NinjaOne splits on spaces). OS targets must pass `kb_number`, and software titles
  `is_sendable_title` (no `|`, not blank), or `plan()` blocks.
  → `docs/design/actions.md#the-parameter-encoding-is-chosen-by-kind`
- **A composed target list goes only to a script that declares its variable**
  (`TargetListSupport`, live or dry): `NotDeclared` is a blocker, an unreadable library stays
  `check_script`'s warning, typed parameters are not checked. Test:
  `a_target_list_goes_only_to_a_script_that_declares_its_variable`.
  → `docs/design/actions.md#a-target-list-goes-only-to-a-script-that-declares-it`
- **The reference scripts never run a program by bare name** (as SYSTEM that is a machine-`PATH`
  lookup): `Get-ShutdownPath`; `Find-Pwsh` only from Program Files with Microsoft's signature;
  `Microsoft.WinGet.Client` loads only after `Get-ModuleSignatureProblem`, every run.
  → `docs/design/actions.md#the-parameter-encoding-is-chosen-by-kind`
- **Confirm tokens are payload-bound, single-use and good for five minutes on both clocks**
  (`Stamp`, test `an_approval_expires_across_a_sleep_and_ignores_a_clock_set_back`).
  `request_hash` destructures `ActionRequest` exhaustively, hashes the *resolved* script and
  run-as, length-prefixed per-device parameters and the plan's **eligible** ids
  (`ConfirmBinding`); ids are not de-duplicated (a repeated id is a `plan()` blocker);
  `run_action` re-plans and re-checks (`confirm_dispatch`), refusing a re-plan that reaches other
  devices as `ConfirmCheck::TargetsChanged`. The token carries the `JobSession` sampled before
  `build_plan`.
  → `docs/design/actions.md#confirm-tokens-are-payload-bound-and-single-use`
- **Guardrails go in `actions::plan` (`blockers`/`warnings`), not in a dialog.** The `dry_run`
  check is also asserted at the dispatch site. The org cap counts organization ids, never names;
  a scan is held to `MAX_DEVICES_PER_ACTION_CEILING`. The offline check reads a cached
  inventory; `ActionPlan.devices_fetched_at` carries its age to the dialog.
  → `docs/design/actions.md#guardrails-live-in-actionsplan`
- **A library script is checked against the library on every plan, live or dry**
  (`plan::check_script`): absent or deactivated is a blocker, an unreadable library a warning.
  `ActionPlan.script` / `.run_as` name what the token binds and the dialog shows them. Test:
  `a_live_script_is_checked_against_the_library_and_named`. → `docs/design/actions.md`
- **Dry run requires a script declaring `dryRun`** (`DryRunSupport::Declared`); the window
  override is per dispatch and audited; a batch held to the window re-checks it before every
  attempt, retries too (`dispatch::send_window`, test
  `a_dispatch_retry_after_the_window_closed_is_not_sent`);
  the "Apply all" preview reads only cached patches (cold = "unknown"). → `docs/design/actions.md`
- **One dispatch surface (`ActionBar`, on Patches and Needs Reboot); run options render once.**
  A retry is `Failed`-only (never `Unknown`) and re-plans from `JobReport.request`.
  → `docs/design/actions.md#there-is-one-dispatch-surface-and-the-run-options-are-shared`
- **The confirmation closes on the batch's first `dispatching` event, never on the click, and no
  error after it offers Re-plan** (`util::RunPhase`, `util::run_failure`; `dispatch_batch` emits that
  event after every refusal point and before the first send). Tests:
  `the_confirmation_closes_when_sending_starts_and_not_before`,
  `nothing_is_planned_while_a_batch_is_being_sent`,
  `only_a_refusal_before_sending_stays_in_the_confirmation_dialog`. The wiring in `confirm_plan`,
  `refresh_jobs`, `clear_session` and the views is not tested.
  → `docs/design/actions.md#the-write-path-device-actions`
- **After a non-dry-run mutating action call `invalidate_current_patches()`** (and
  `invalidate_fleet_devices()` after a reboot); never `clear_lookups_cache()`; never drop
  `last_result`. A dry run invalidates nothing and raises no stale banner. The poller
  invalidates at most once per tick (never debounced across ticks, never stale-without-bump).
  → `docs/design/actions.md#after-a-mutating-action-invalidate-the-current-patch-cache`
- **Jobs are tenant-stamped; the poller is single-claim** (`try_claim_job_poller` /
  `release_job_poller_if_idle`). Dispatch appends jobs before claiming. Every write-path store
  re-checks the `JobSession` sampled before the first `.await`; so does every send attempt
  (retries too), through the one `dispatch::send_guard`, whose refusal carries the reason the job
  records. The guard also reads the live `settings.actions.enabled`, scans included (test
  `turning_patch_actions_off_stops_a_batch_mid_dispatch`). `device_progress` asks the session only.
  → `docs/design/actions.md#job-state-is-tenant-stamped-the-poller-is-single-claim`
- **`/jobs` is display-only** (`commands::live_jobs`, polled by `util::live_jobs_due`), never a
  resolution source. Its `df` (the result's scope) is a saving only: the rows are still joined
  against the result's devices, and a refused filter falls back to the whole list.
  → `docs/design/actions.md#resolving-a-dispatched-action-from-activities`
- **A job resolves from `/activities` only, one read per device per tick** (`poller::feed_reads`,
  at most `MAX_FEED_READS_IN_FLIGHT` in flight; a 50-row read, repeated at 500 only when
  `window_may_be_cut_short`; `Activity.data` stays raw until `exit_code()`): `statusCode` is
  lifecycle, `activityResult` is the verdict, exit code from `data`; `newerThan` is an activity
  **id**, so the time floor is applied client-side; `is_action_activity(kind, type)` and
  `is_run_code(kind, code)` accept only the types and codes that kind emits. Native runs write
  start and end as separate activities with kind-prefixed codes (`model::NATIVE_END_CODES`);
  fixtures use the vendor's codes. The third tier is FIFO (earliest unclaimed match; `pending` is
  oldest first) and claims what it binds even for a job holding an unseen dispatch id.
  → `docs/design/actions.md#resolving-a-dispatched-action-from-activities`
- **The wait between ticks is `poller::next_poll_interval`**: 15 s, 30 s or 60 s by the *youngest*
  pending job's age (5 and 15 minutes), or `failure_backoff` if longer, never over 60 s. Sleep it in
  `POLL_INTERVAL` steps so a new batch is not left waiting. Tests:
  `the_poll_interval_widens_as_the_youngest_job_ages`, `a_new_job_brings_the_poll_interval_back_to_15_s`.
  → `docs/design/actions.md#one-read-per-device-per-tick`
- **`TimedOut` needs a successful read after the deadline**; failed reads hold an overdue job for
  `MAX_OVERDUE_READ_FAILURES` ticks in a row (`poller::hold_unread`), counted in ticks, never by the
  clock. Tests: `an_overdue_job_is_settled_by_the_feed_and_not_by_a_failed_read`,
  `an_overdue_job_whose_feed_stays_unreadable_times_out_at_the_bound`.
  → `docs/design/actions.md#one-read-per-device-per-tick`
- **Opening audit records are written once per batch, before any task is spawned, and a
  dispatch task that panics still yields an `Unknown` job** (`dispatch::fill_unreported`, dated
  from the batch start) so the poller resolves it and its opening record gets its close.
  → `docs/design/actions.md#resolving-a-dispatched-action-from-activities`
- **Every job NinjaOne accepted or may have gets an `AuditEntry::sent` record when the batch
  returns, and the app's exit closes whatever is unsettled, a batch mid-dispatch included**
  (`RunEvent::Exit` → `AppState::close_for_exit`; each device goes through
  `DispatchTracker::begin_send`/`report`, and none is sent once the exit has closed them. Test:
  `an_exit_mid_batch_closes_each_open_record_once`); job ids are clock-seeded so they do not
  repeat across launches.
  → `docs/design/actions.md#resolving-a-dispatched-action-from-activities`
- **Audit `parameters`, `runAs` and `reason` are `audit::Redacted`**, constructible only through
  `Redacted::of`, which runs the redaction; never add a raw-string path into the log. The last two
  are omitted when not sent (`an_opening_audit_record_names_the_run_as_and_the_reboot_reason`).
  → `docs/design/actions.md#the-audit-log-redacts-credentials-in-every-shape-a-script-takes-them`
- **The audit log is never deleted from:** past `ROTATE_AT_BYTES` it moves aside as a dated
  generation (no-clobber link), an append after a torn record starts a new line, and the reader
  decodes per line and reads generations newest first only until it has the tail.
  → `docs/design/actions.md#the-log-rotates-and-nothing-in-it-is-ever-deleted`