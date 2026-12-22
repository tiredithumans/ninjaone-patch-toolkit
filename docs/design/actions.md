# The write path: device actions

Contract lines: [AGENTS.md → Domain rules](../../AGENTS.md#domain-rules--read-the-file-before-you-change-the-domain).
Code: `src-tauri/src/actions/` (domain + `plan()`; `kind`, `job`, `planning`, `parameters`,
`activity`, `audit`, re-exported flat as `crate::actions::*`), `src-tauri/src/api/actions.rs` (the
POSTs), `src-tauri/src/commands/actions/` (`mod.rs` the commands, `plan.rs`, `confirm.rs`,
`dispatch.rs`, `poller.rs`),
`src-tauri/src/api/activities.rs`, `web-rs/src/app/actions.rs` (UI).

The feature is opt-in (`settings.actions.enabled`, default false) and every command re-checks
`require_actions_enabled` — a stale frontend must not be able to widen the blast radius. It is a
hand-placed call rather than something the type system demands, so
`commands::actions::tests::every_mutating_command_checks_that_actions_are_enabled` derives the
command list from the source and fails if a new one skips it. Read-only handlers over local job
state are the documented exceptions and are named in that test.

That check runs once, as a batch starts, so turning Patch actions off used to stop nothing already
dispatching. The batch's `dispatch::send_guard` now reads the live setting before every attempt of
every send. A device still queued, or waiting out a 429, records `Skipped("not sent: Patch actions
were turned off while the batch was dispatching")`. A scan stops too, since it is dispatched behind
the same switch. A request NinjaOne has already taken is not recalled, and its job is still polled.

For the operator to reach that switch, the confirmation dialog, whose overlay covers the header,
must close while the batch is still being sent. It closes on the batch's first `dispatching` event,
which `dispatch_batch` emits before the first send, and not on the click. `run_action` re-plans
first and can still refuse (actions off, a new blocker, an expired approval), and that reason
belongs in the dialog, beside Re-plan. `util::RunPhase` follows the one call in flight. The reply
and the events travel separately, so the reply closes the dialog itself if no event came, and an
event that lands after the reply is ignored. The window override is cleared when the dialog closes,
not again on the reply: by then it may be ticked for the next dispatch.

An error after sending has started never goes to the dialog, where nobody would see it and Re-plan
would send again. `util::run_failure` makes it a toast that says to check Jobs first. A call whose
session ended here while it was out ends in a toast too, because nothing on screen can say what it
sent.

While the batch goes out, the Jobs tab says how many devices are done and that turning Patch actions
off stops the rest, and the action bar says "Sending N of M…" with a link there. The count is of
devices dealt with, not sent: some were skipped or rejected. The backend's job store gets the
batch's rows only when the batch ends, so `refresh_jobs` merges instead of replacing, **Clear
finished** waits, and Sign out counts the devices not sent yet in its warning. A query that began
before the batch ended leaves the stale-results banner up when it lands
(`util::result_is_current`). One plan or dispatch runs at a time (`claim_dispatch`).

## There is no per-KB apply endpoint, so there are two apply paths and the UI names both

`/device/{id}/patch/{os,software}/apply` installs everything approved on the device and cannot be
told which patches to install. Targeting specific patches is possible **only** via a library
script that accepts a target list. Those are different mechanisms with different blast radii, so
they are different `ActionKind`s — `OsPatchApply`/`SoftwarePatchApply` ("Apply all …") vs
`OsPatchRemediate`/`SoftwarePatchRemediate` ("Apply selected …") — grouped under separate
headings in `ACTION_GROUPS` (`web-rs/src/app/actions.rs`). Presenting them as one "Apply" button
is a real hazard: ticking one row under *By patch* grouping and pressing Apply installs the
device's whole approved backlog, and nothing says so. `plan()` warns on the native kinds and
names the targeted counterpart (`untargeted_counterpart` / `targeted_counterpart`). Don't
collapse the pairs back into one action.

### Remediation script ids are resolved backend-side

The remediation script ids live in `settings.actions.{os,software}_patch_script_id` and are
resolved **backend-side** from Settings (`actions::remediation_script_id`), never taken from the
request — the kind carries guardrails a hand-picked `Script` doesn't. An unset id is a `plan()`
blocker, and so is an empty target list (a script with an empty allow list reports success having
installed nothing) — batch-wide in `plan()`, and per device in `build_plan`
(`untargeted_remediation_blocker`). `plan()` sees the targets only flattened, so a request naming
a device it held no targets for used to pass, and `send_action`'s refusal tested the composed
string, which always carries `rebootBehavior` and `dryRun` and so was never empty; it now reads
the device's own recorded targets. `AutomationScript::accepts_kb_allow_list` still gates the
per-KB checkbox on the hand-driven `ScriptPicker` path, and a tick left on while the picked script
declares no `kbAllowList` (the checkbox hidden) is not sent.

### A target list goes only to a script that declares it

The opposite failure to an empty list is a script that never reads it: that one installs
everything it finds, while the dialog names the few patches that were ticked. The declaration
used to decide only whether the picker offered its checkbox. A remediation id from Settings was
sent `kbAllowList=` or `productAllowListB64=` whatever script it named, on a live run with no word
in the dialog. `build_plan` now classifies the resolved script as a `TargetListSupport`, and
`plan()` blocks `NotDeclared`, live or dry, naming the script, the variable its kind sends and the
README step that adds it. The variable is the kind's own (`accepts_target_list`), so an OS script
configured as the software one is caught too.

It is asked only when a list is composed: hand-typed parameters are sent verbatim and carry no
target, and an untargeted `Script` has nothing to ignore. A library that cannot be read is
`NotChecked`, which does not block, unlike the dry-run check: `check_script` already warns, and an
outage must not stop a script NinjaOne would still run. An absent script is `check_script`'s
blocker.

### A REJECTED target is named, not refused

A remediation script installs whatever it is told, and nothing on the write path read a patch's
status, so a patch NinjaOne records as REJECTED could be ticked and installed with no word in the
dialog. `build_plan` peeks the same cached current patches the Apply-all preview reads and
`actions::rejected_targets_warning` names each ticked patch rejected on the device it is sent to
(KB number for OS, title for software). A warning, not a blocker: overriding a rejection can be
deliberate. A cold cache adds nothing rather than guessing; the rows ticked showed each status.

### The confirm dialog says the targets in words

The parameter block is the literal string sent, and stays: the toolkit never sends a string the
operator has not seen. For software that string is base64, so above it the dialog lists each
eligible device's targets as titles or KBs (`util::target_lines`, read from the same
`device_targets` the backend composes from). It also states first whether the dispatch is a dry
run or live (`util::confirm_mode_line`) — the heading reads the same either way, and Dry run,
on by default, reaches only the script-driven kinds, so a native apply or reboot planned with it
ticked says it runs for real. That line answers a tick the operator could see: a plan from the
Needs Reboot bar or a Jobs retry, neither of which shows the checkbox, skips it
(`PendingAction::dry_run_shown`).

### The parameter encoding is chosen by kind

`build_parameters` sends `kbAllowList=` (comma-separated KBs) for OS and `productAllowListB64=`
(base64 of titles joined by `|`) for software, because NinjaOne splits `parameters` on
**spaces** and product titles contain them. The software arm was dead code until
`SoftwarePatchRemediate` existed: the only caller composed for `ActionKind::Script`, which falls
to the `kbAllowList` arm, so a software remediation script was handed a KB list — and third-party
patches carry no KB, so it was always empty.

Because the string is space-split, a KB target is spliced in unquoted, so `plan()` blocks any
target of a KB-encoded kind that is not digits after an optional, case-insensitive `KB` prefix
(`actions::kb_number`): `"123 dryRun=false"` would otherwise add a key of its own. The check reads
`commands::actions::plan::composed_targets` — exactly the targets that will be composed, so a
hand-typed string (sent verbatim) and the native endpoints are not checked against targets they
never send. `build_parameters` also drops a malformed KB, in case a caller skips the planner.
Software targets are free-form product titles, and base64 keeps their spaces out of the
space-split string. Inside the base64, though, the titles are joined by `|`, and the script splits
the decoded list on `|`. So `plan()` blocks a software target that contains `|` (it would reach the
script as several products, none of which the dialog listed) or is blank (the script refuses the
device's whole list), and `build_parameters` drops both (`actions::is_sendable_title`). The README
used to admit the ambiguity, but nothing enforced it.

The receiving end is [`remediation/`](../../remediation/README.md): reference scripts that parse
exactly this string, strictly (an unknown key, a malformed KB or an empty list exits 1 rather
than installing nothing and reporting success). `remediation/tests/fixtures/parameter-contract.json`
is read by both `build_parameters_matches_the_reference_script_fixture` and the scripts' Pester
suites, so changing the encoding here fails a test until the scripts follow. A library script is
only sent a target list, or allowed a dry run, when it **declares** the `kbAllowList` /
`productAllowListB64` / `dryRun` script variable (`AutomationScript`), so the import instructions
there name the variables to declare.

The reference scripts run as SYSTEM on every device they are sent to, so a local user on one of
those devices must not be able to steer them. They never run a program by bare name, because as
SYSTEM a bare name is looked up on the machine `PATH`, and that often lists a folder any local
user can write (a folder created under `C:\` inherits Modify for Authenticated Users).
`shutdown.exe` is called by its full path (`Get-ShutdownPath`). The software script's switch to
PowerShell 7 (`Find-Pwsh`) used to take the first `pwsh.exe` on `PATH`. Any software remediation
to the device, a dry run included, then ran a planted `pwsh.exe` as SYSTEM, before the parameters
were even read. It now accepts only `Program Files\PowerShell\7\pwsh.exe`, and only when its
Authenticode signature is Microsoft's. It also loads `Microsoft.WinGet.Client`, which it installs
from the PowerShell Gallery unpinned, only after `Get-ModuleSignatureProblem` finds it signed by
Microsoft. The rule is PowerShellGet's own: a Microsoft-signed catalog the files still match,
else a Microsoft-signed manifest plus a valid signature on every code file, and Microsoft's on
the `Microsoft.*` ones. Hidden files count (`Get-ModuleCodeFile` lists with `-Force`): without it a
DLL or script carrying the hidden attribute, or in a hidden folder, was left out of the list and
ran as SYSTEM unchecked. It checks before every load, so a copy installed by an earlier run is
checked too.

## Selection is per patch row; dispatch is per device, with per-device targets

`DeviceSelection.patches` maps each ticked row's `patch_key` → a `SelectedPatch { kb, name,
is_os }`, and a device enters the selection with its first ticked row and leaves with its last.
Ticking a row must **not** tick the device's other rows: it once did, which swept every KB on the
device into `kbAllowList` and made the one path capable of per-patch targeting unable to receive a
subset.

A dispatch sends each device **only the patches ticked on it** (`util::targets_by_device` →
`ActionRequest.device_targets` → `commands::actions::plan::per_device_parameters`, a
`BTreeMap<i64, String>` carried on `DispatchContext`). This covers **every** path that sends an
allow list — both remediation kinds *and* the script picker's "Target only the selected KBs".
There is no batch-wide `targets` field: it handed every device the union of the selection, which
is invisible in a dialog showing one parameter string. Don't reintroduce one; a genuinely uniform
string is what the verbatim `parameters` field is for, and it is honored only on the `Script`
path where the operator can actually type it.

Devices with nothing ticked *of that family* are dropped from a remediation's `device_ids`
entirely rather than dispatched with an empty list. A hand-picked `Script` keeps them (the
operator chose them and the script may not need a list), and `build_plan` warns, naming them via
`untargeted_names` / `summarize_names`.

What the *native* Apply does on those devices is still all-or-nothing — that's the endpoint, not
the selection model — so don't "fix" that gap by widening selection again.

### "Apply all" shows what it will install before it is confirmed

The native endpoint takes no list, so the confirm dialog is the only place the operator can see
the backlog they are approving. `plan()` attaches an `ApplyPreview` to the two native applies
(`actions::apply_preview`): per eligible device, the count of current-patch records with status
`APPROVED` (what the endpoint installs) and `MANUAL` (NinjaOne's "pending approval", which it
does **not** install — `PatchStatus::Pending.api_value()`), counted from the family's whole-fleet
current-patch cache, with that cache's fetch time.

- The planner **never fetches** for it. `AppState::cached_current_patches` peeks the
  `TenantCache` slots (tenant-checked, TTL ignored — the dialog states the fetch time instead);
  a cold family is `known: false` and the dialog says "unknown (patch data not loaded)", never
  zero. Paging a six-figure feed to draw a dialog would make every plan wait on it.
- A copy fetched for one identity scope (see
  [query-cache.md](./query-cache.md#a-scoped-query-with-no-fresh-fleet-copy-fetches-only-its-scope))
  is read only when the inventory places **every** target in that scope
  (`IdentityScope::names`); the whole-fleet copy covers any device, and the fresher of the two
  wins. A target the scoped copy never asked about would otherwise preview as "nothing approved".
- A post-action `invalidate_current_patches()` clears the slot, so the preview never counts
  patches the previous apply may already have installed.
- A device with **zero** approved patches is a `plan()` *warning*, not a blocker: the apply
  "succeeds" and installs nothing while the rows the operator was looking at sit in `MANUAL`.

Third-party patches carry no KB (the software feed has no `kbNumber`), so they are targeted by
**product title** instead; an OS remediation silently skips them and vice versa, mirroring the
asymmetry of the two feeds.

### The Needs Reboot tab selects devices, in a map of its own

The Needs Reboot tab lists devices, not patches, so it selects **devices**
(`ActionState.device_selected`, `util::SelectionSource::Devices`). It is a separate map from the
row selection on purpose: a device ticked there has no patch rows, and folding it into
`selected` would either tick the device's rows (the sweep this section exists to forbid) or put a
row-less device where a remediation reads targets. From a device-level selection only
`util::device_selection_allows` kinds are reachable — Reboot and the two scans. The remediation
kinds need per-patch targets it cannot supply; the native "Apply all" needs none, but it installs a
backlog that tab never shows, so it stays where the patches it reaches are listed; a script is
chosen next to the selection it may target. Those buttons are disabled with
`util::source_disabled_reason`, and the request goes through the same `build_action_request` so
the run options reach exactly the kinds they reach from the Patches tab. The device selection is
cleared with the row selection (`clear_selection`) and pruned on a refresh of the same query against the fresh
reboot list (`util::prune_device_level_selection`), since a device that just rebooted no longer
belongs in it.

## `ReplaySafety::ActOnce` on every POST

`request_raw`'s timeout arm would otherwise replay the body and re-run the action; 429/401 still
replay (the gateway rejected before the device queue). Every ambiguous outcome — a timeout or a
connection lost after send, a 5xx, an unreadable 2xx body — fails with the `api::OutcomeUnknown`
type, and `commands::actions::dispatch::record_dispatch` turns it into `JobState::Unknown`: polled, never
auto-retried. Only a 4xx, a connect failure or a local refusal is `Failed`. See
[api-client.md](./api-client.md#an-ambiguous-write-fails-with-the-outcomeunknown-type-never-a-phrase).

A job that settles at dispatch (`Failed`) never reaches the poller, which writes the other closing
audit records, so `dispatch_one` writes its `AuditEntry::closing` itself — otherwise the trail
held only "dispatching" for a request NinjaOne rejected.

## Confirm tokens are payload-bound and single-use

`plan_action` hashes **everything that reaches NinjaOne or that the guardrails read** — kind ‖
sorted device ids ‖ script ref ‖ **resolved** script ‖ per-device parameters ‖ **resolved**
run_as ‖ reboot choice ‖ reboot mode ‖ reboot reason ‖ include_offline ‖ override_window ‖
dry_run ‖ **the plan's eligible device ids** — into a 5-minute token; `run_action` re-plans from
scratch and re-checks the hash (`confirm::confirm_dispatch`).

- The five minutes must hold on the monotonic **and** the wall clock (`state::stamp::Stamp`, see
  [query-cache.md](./query-cache.md#one-cache-protocol-one-type)). They ran on an `Instant` alone,
  which stops while the computer sleeps, so an approval given before the lid closed could still
  dispatch hours later.

- The eligible ids are what the dialog said the action would run on, and `run_action` dispatches
  to whatever its *re-plan* finds eligible. Which requested devices are eligible depends on state
  the request does not carry: online status, inventory membership, Settings' offline switch. The
  token used to bind only the request. A device skipped as offline at review that came back online
  before Run (the poller drops the device cache on every settle, so the re-plan usually refetches
  it) was dispatched to, and with a forced reboot the operator had typed the smaller count to
  confirm. It also got per-device parameters the dialog, which lists eligible devices only, never
  showed. The binding (`actions::ConfirmBinding`) keeps the ids beside the hash, so
  `AppState::take_confirmation` can tell this refusal apart (`ConfirmCheck::TargetsChanged`).
  The message names the devices added and dropped and says to review again, and the token is
  spent like any other attempt's.

- The reboot reason is sent to NinjaOne and lands in its activity feed as the server-side record
  of why the machine went down, so it is bound too (length-prefixed, as dispatched: `None` is an
  empty string). It used to be excluded alongside the display-only `script_name`, so the reason
  could be edited after review under the same approval.

- The run-as identity is resolved in `build_plan` (`resolve_run_as`: a blank request means the
  Settings default) and `run_action` dispatches that value. It used to fall back to Settings
  *after* the token check, so the default could change between review and confirm and the
  dispatch ran as a different identity under the same approval.
- The device ids are sorted but **not de-duplicated**, and a repeated id is a `plan()` blocker. The
  hash used to de-duplicate while `plan()` and the dispatch loop did not, so an approval for `[5]`
  validated `[5, 5]` — the same script run twice on one machine.

- The parameters are hashed as `canonical_parameters` — every device's own string, bound to its
  id — so re-ticking one row on one device invalidates the approval.
- The *resolved* script is hashed separately because for a remediation kind it comes from
  Settings rather than from the request, so an id edited while the dialog is open would otherwise
  run a different script under the same approval.
- `canonical_parameters` **length-prefixes each value**. The `0x1f` separator discipline is
  enough for fields the toolkit composes, but a parameter string can be *typed by hand* in the
  script picker, so `{1: "a\u{1e}2=b"}` rendered identically to `{1: "a", 2: "b"}` — two
  different dispatches sharing one approval.
- Editing the selection after the dialog opened invalidates the approval rather than widening it.
- `request_hash` **destructures `ActionRequest` exhaustively**, so a new field is a compile error
  there rather than a silent omission — which is exactly how `include_offline`,
  `override_window` and `run_as` came to be missing (the first two gate `plan()`'s offline warning
  and maintenance-window blocker; the third is the execution identity).
- Fields are separated by `0x1f` so two different requests can't concatenate to one hash input.
- The token is stamped with the `JobSession` (tenant + jobs epoch) taken **before** `build_plan`,
  and `store_pending_confirm` re-checks it under the slot lock. It used to read the tenant at
  store time, after the plan's fetches, so a sign-out and sign-in (same tenant, different
  operator) or a tenant switch in that gap left a token stamped for the new session, which
  `run_action`'s re-plan under that session then matched. `clear_jobs` bumps the epoch before it
  clears, so the late store is refused and `plan_action` says to plan again.

## There is one dispatch surface, and the run options are shared

Everything dispatches from the `ActionBar`, next to the selection it targets — on the Patches tab
(patch rows) and the Needs Reboot tab (devices, `source=SelectionSource::Devices`). It is one
component on both, reading the same run-option signals, not a second surface; from the device
source it simply omits the script-only options row and the script picker, which nothing it can
reach reads. The `ScriptPicker` opens in a dialog from the bar's "Run a script…" (`ScriptDialog`,
which names the bar's options rather than repeating them), and the Jobs tab is history plus a
Retry that re-opens the same plan → confirm dialog (below).

**The bar is one row whatever is selected**, and a single line of hint and Options while nothing
is: the action groups are hidden (CSS, still mounted) until the first tick — see
[frontend.md](./frontend.md#operator-ux). It used to grow by ~300px of option rows on the
first tick, pushing the ticked row out of view and, once scrolled, covering ~40% of the window.
The run options now sit behind an **Options** button (`RunOptions`, a `menu::Popover` whose panel
stays mounted while closed: `RunAsSelect` fetches the sampled device's roles as it mounts, and a
remount per opening refetched them) whose label says what they will do to the next dispatch
(`util::options_label`: "Dry run", or "Live" in the warn colour, plus any window override or
offline targets). Reboot's mode and reason are asked for in the Reboot button's own popover
(`RebootPopover`, the only place they render), whose Review waits for a reason
(`util::reboot_reason_missing`, the backend's trim rule) instead of the dialog opening only to
say so. "Apply selected" shows its distinct patches per family beside its heading
(`util::remediation_short`, the per-device detail on hover) and a ⚠ for ticked OS rows it cannot
send: those buttons are only trustworthy while the target list is visible. The headings read
"Apply all approved" / "Apply selected", like the kind labels the dialog and the audit trail use;
they used to say "Install", so one action had two names.

**A dispatch does not leave the tab.** It used to switch to Jobs, so sending Software after OS
from the same selection was a round trip. The toast offers **View jobs** (`ToastAction`, an enum:
a callback made inside the async dispatch would have no reactive owner), the Jobs tab counts what
is in flight, and the batch is announced when every job has settled (`util::take_finished_batches`,
keyed by job ids since progress events carry no batch id; an `Unknown` job is still polled, so it
holds the announcement; an error toast on screen is not replaced by one). A batch with a failed or
timed-out device, or with none that completed, is announced as an error, which stays 12 s, and the Jobs tab keeps a "2 failed" badge
(`util::jobs_failed_badge`) until those rows are cleared. The toast's counts come
from the batch's jobs, not its plan (`batch_counts`), so a device the send guard stopped counts as
skipped, and a batch where nothing went out is an error toast that says so
(`util::dispatch_toast`), never "Dispatched to 0 devices".

`Run
as`, `Restart the device after installing` and `Dry run` are rendered **once** and reach every
`runs_a_script()` kind — they mean the same thing for a remediation install and a hand-picked
script, and duplicating the controls across two tabs while they wrote the same signals meant
ticking "Dry run" in the Jobs tab silently changed what an Apply button did. (The labels now read
`Restart afterwards if a restart is pending` — the OS script also acts on a restart pending from
before the run — and `Dry run (installs nothing; …)`, which says the report is in NinjaOne's
activity, since v2 returns no script output.) Each options row in the panel carries a label naming
the actions it reaches: the native endpoints take no parameters, have no
preview mode and run as NinjaOne's agent, so an unlabelled "Dry run" beside them reads as
protection they cannot give. The maintenance-window override sits in the "Applies to every
action" row for the same reason: it is one choice about the next dispatch, not a per-button one.
So does "Include offline devices", which is disabled while Settings forbids offline targets
(`util::offline_targets_offered`) and only then sent: `plan()` needs both switches, and it used to
be offered regardless and then ignored. An offline device's skip reason names whichever switch is
off.

Online or offline is read from the whole-fleet device inventory, which `build_plan` takes from
the cache (`AppState::fleet_devices_with_time`, up to `DEVICE_TTL`, 15 minutes old) rather than
refetching per plan. The dialog used to state it as current. The plan now carries the inventory's
fetch time (`ActionPlan.devices_fetched_at`) and the dialog says "Online/offline status as of
HH:MM UTC" (`util::device_status_as_of`).

### Run as is a menu of what NinjaOne reports

The spec types `runAs` only as "Credential role/identifier". It takes a role string (`system`,
`loggedonuser`, `SR_LOCAL_ADMINISTRATOR`, `SR_DOMAIN_ADMINISTRATOR`, `SR_MAC_SCRIPT`,
`SR_LINUX_SCRIPT`) or a stored credential's id as a string, as the community
[NinjaOne PowerShell module](https://docs.homotechsual.dev/modules/ninjaone/commandlets/invoke/script-or-action/)
documents. The value is case-sensitive and sent verbatim, so the action bar offers a closed
`<select>` instead of free text: "Settings default (…)" (blank, resolved by `resolve_run_as`), the
first selected device's `scripting/options` roles, and its stored credentials by name
(`RunAsOptions.credentials`). Labels come from `util::run_as_label` and match only the exact
spelling. A value neither list has (a retry restoring what a job was sent with) stays as an
option, because a menu without it would show the first entry while sending the old value. Settings
has no device to ask, so it offers the four Windows roles plus the saved value if it is anything
else.

NinjaOne's **Windows 3rd Party Patching** preferred credential is a policy slot that NinjaOne's
own patch engine uses, not a script run-as role. The scripting slots are the local-admin,
domain-admin, Mac and Linux ones, so a script cannot ask for the 3rd-party slot by role. Picking
the same stored credential by name under **Credentials** sends its id, which reaches the same
account.

The Jobs tab shows each row's targets (`util::job_targets_summary`, from its `JobRequest`), a Mode
that says what the job was sent rather than what any install might do (`job_mode_label`: only a
reboot, a native apply, or a script sent `rebootBehavior=Auto` mentions a restart), and, for a
remediation, the reference scripts' meaning of its exit code (`util::remediation_exit_meaning`,
the `remediation/README.md` table).

## A retry is a re-plan, never a replay

Every `JobReport` carries a `JobRequest` — what that one device was sent: the script ref, a
`Script`'s typed parameters, the **resolved** run-as, reboot choice/mode/reason, `include_offline`
and the device's own targets — only when they were composed into its parameters; a `Script`'s
typed string is sent verbatim and composes none, so neither the job nor `build_plan`'s
"empty allow list" warning (`plan::empty_allow_list_warning`) speaks of targets never sent
(`commands::actions::job_request`, which destructures
`ActionRequest` exhaustively like `request_hash`). The Jobs tab rebuilds an `ActionRequest` from it
(`util::retry_request`) and sends it through `plan_action`, so a retry gets a fresh payload-bound
token and every `plan()` guardrail re-runs against current state. Nothing re-sends a POST.

- Only `JobState::Failed` is retryable (`util::retry_blocked_reason`). `Unknown` means the
  action may already have reached the device — replaying it is what `ReplaySafety::ActOnce`
  refuses — and a running or finished job has nothing to retry.
- `override_window` is **not** recorded: an override approved for the original dispatch says
  nothing about the moment of the retry, so the maintenance window is re-evaluated.
- The recorded run-as is the resolved one, so a changed Settings default does not change who a
  retry runs as without the dialog saying so.
- "Retry N failed" rebuilds one request from a batch's failed rows; jobs whose kind, dry-run flag
  or options differ are refused rather than merged, since one would run with the other's options.
- The typed parameters are held in memory only, as the request they came from was; the audit log
  keeps its redacted copy.

## Guardrails live in `actions::plan`

`plan()` is pure with an injected clock. Adding a guardrail means extending `blockers`/`warnings`
there, not adding a dialog. The one exception is the `dry_run` check, which is *also* asserted at
the dispatch site in `send_action` — defense in depth, so a new `ActionKind` whose
`supports_dry_run()` is wrong can't send a real mutating POST while the UI says "Dry run", and a
script dispatch whose parameter string lacks the `dryRun=true` token
(`dispatch::carries_dry_run_flag`) is refused rather than run for real.

- **The organization cap counts organization ids**, not names (`OrgKey`). Counting names let two
  organizations that share a display name pass a cap of 1 as one. Any number of organizations
  missing from the lookup cache passed the same way, since they all read "(unknown
  organization)". A device that reports no organization counts as one of its own. The blocker
  and `ActionPlan.organizations` add the id to a name only where the name alone would read as one
  organization (`Contoso (#1), Contoso (#2)`). Each device still shows the plain name.
- **A scan is held to `MAX_DEVICES_PER_ACTION_CEILING`** (500), as a blocker. It is exempt from the
  Settings cap, the confirmation and the window because it changes nothing on the device. But it
  costs a POST per device and an activity read per device on every poll tick until it settles,
  and its in-flight jobs are never evicted. Nothing else bounded it: ticking a few 500-row groups
  and pressing Scan sent thousands. `AppState::apply_job_updates` also looks rows up through an
  id index built once per tick instead of a linear search per update, under the jobs lock.

## A dry run is allowed only for a script that declares `dryRun`

NinjaOne has no preview mode. A toolkit "dry run" only appends `dryRun=true` to the composed
parameter string, so a script that never reads it **runs for real** while the Jobs tab and the
audit trail say "Dry run". `supports_dry_run()` (true for every script-running kind) is therefore
necessary but not sufficient: `build_plan` resolves the script and classifies it as a
`DryRunSupport`, and `plan()` blocks every value but `Declared`.

- `Declared` means the library entry declares a `dryRun` script variable (name match,
  case-insensitive) or a parameter line containing `dryRun` as a whole token
  (`AutomationScript::accepts_dry_run`), so `-NoDryRunSupport` does not count. The target-list
  variables are matched the same way.
- A built-in action (`ScriptRef::Action`) takes no `dryRun`: blocked.
- **Hand-typed parameters with Dry run on are blocked**, whatever the script declares. They are
  sent verbatim, so no flag is added; the alternative — appending `dryRun=true` when the string
  lacks it — would rewrite what the operator typed and put a parse of free-form text between them
  and a live run. Clearing the box composes the parameters instead, which always carry the flag.
- The library is read for a dry run of a script, on plan **and** on confirm (`run_action`
  re-plans), so a script edited to drop `dryRun` between review and confirm is refused. A library
  that cannot be read, or no longer lists the id, is `Unverified` — blocked, fail closed.
- A **live** run of a library script reads it too (`plan::check_script`). It used not to, to save
  the round trip, which left the dangerous half unchecked: a remediation id mistyped in Settings
  ran whatever script held that number. An id the library does not list, or lists as deactivated,
  is a blocker; a library that cannot be read is a warning, so a listing outage does not stop a
  script NinjaOne would still run. The plan carries the script as the library names it and the
  resolved run-as (`ActionPlan.script`, `.run_as`), and the dialog shows both — they are what the
  token binds. The frontend drops its Run-as choice with the session, like the script id.
- `ScriptSummary.accepts_dry_run` lets the action bar disable the affected buttons while Dry run is
  on, and name the scripts that cannot preview; it is advisory, the planner decides.

## The maintenance window

`ActionSettings.window_days` (`0` = Sunday), `window_start_minute`, `window_end_minute` (an end
before the start wraps past midnight; the day is the day the window *opened*). `window_is_open`
reads `jiff::ZonedDateTime::now()` — **this computer's clock**, not the devices' (NinjaOne exposes
no device time zone on this path) — so the blocker, the Settings editor and the override checkbox
all say "this computer's time", and the blocker prints the UTC offset. A zone that cannot be read
keeps the window closed, and the blocker says so: jiff would otherwise fall back to UTC (on
Windows, for a zone name missing from its mapping table) and open the window hours off. `save_settings` rejects times
outside a day, days outside 0–6, a zero-length window and an enforced window with no days, and
stores the days sorted and de-duplicated.

The override is two switches, and the blocker names whichever is missing:
`allow_window_override` in Settings *permits* it; the action bar's "Override the maintenance
window for this dispatch" (`override_window` on the request) *requests* it. The checkbox is shown
only while the window is enforced and overridable — not "only while it is closed", which would
need a second copy of `window_is_open` against the webview's clock that could disagree at the
boundary; an override requested inside an open window is inert. It is bound into the confirm
token, sent only while the checkbox is shown, and **cleared as every dispatch starts sending and by
`clear_session()`** so it cannot silently carry over — not even into the next session when a
dispatch is cut short by a sign-out or tenant switch. When it actually bypasses a closed window, `ActionPlan.window_overridden` is
set and every opening audit record carries `windowOverride: true` (omitted otherwise, so ordinary
records keep their shape); the audit trail shows "Live (window override)".

`plan()` reads the window once, but a batch wider than the dispatch semaphore can queue its tail
for minutes, and those devices used to be sent whenever their permit came, past the window's end.
A 429 did the same to a request already under way, parking it for up to a minute per retry. So the
batch's one guard (`dispatch::send_guard`) re-reads the window when a device's permit comes
(`dispatch::send_if_current`) and again **before every attempt** of its POST, against the batch's
settings snapshot and this computer's clock, through the same `window_is_open`. A device it stops
was rejected every time it was asked for, so it records `Skipped("not sent: maintenance window
closed while dispatching")`. `dispatch::send_window` exempts what `plan()` exempts — a scan, a
window not enforced — and a batch sent under an override (`window_overridden`). An override
requested while the window was open overrode nothing, so it does not exempt the batch.

## After a mutating action, invalidate the current-patch cache

Call `invalidate_current_patches()` (and `invalidate_fleet_devices()` after a reboot) —
`clear_lookups_cache()` is too blunt, and the 120 s current-patch TTL would otherwise serve
pre-action data. `last_result` is deliberately *not* dropped; the frontend raises a stale-results
banner instead. **A dry run does neither**: `invalidate_after` takes `dry_run` and returns early,
and `confirm_plan` sets `results_stale` only for a non-dry-run mutating kind — `dry_run` defaults
on, so every default preview used to raise the banner and its Refresh link forced a whole-fleet
refetch. See [query-cache.md](./query-cache.md#the-stores-are-epoch-gated-and-the-fetches-are-single-flight)
for how the invalidation survives an in-flight fetch.

The poller invalidates **at most once per tick** (`settle_tick` keeps one bool, set by the
`invalidate_after` call that actually dropped something, so a scan settling first does not use
it up). The dedupe used to be per kind, so an apply and a reboot settling in the same tick bumped
every epoch twice, and each bump makes a whole-fleet fetch already in flight discard its rows.
One bool is enough because every mutating kind drops the same slots (`can_reboot` is
`is_mutating`). It is not debounced across ticks and never "marks stale" without bumping the
epoch: a fetch started before a settle must not store.

## Job state is tenant-stamped; the poller is single-claim

Job state lives in `AppState.jobs` (methods in `state/jobs.rs`), mirroring `last_result` — a
tenant switch reads as a miss. The poller is single-claim (`try_claim_job_poller`) and emits `action:progress` (no capability change
needed; `core:event:default` already covers it). It retires via `release_job_poller_if_idle()`,
which re-checks for pending jobs **and** clears the claim flag under the jobs lock. Dispatch
appends its jobs before calling `try_claim_job_poller`, so a batch landing during shutdown is
either seen (the poller keeps going) or strictly after the release (its own claim succeeds).
Releasing unconditionally left jobs dispatched in that gap with no poller at all.

The tenant stamp cannot see a sign-out and sign-in on the same instance, so the write path also
carries a **`JobSession`** (tenant + jobs epoch; `clear_jobs` bumps the epoch before clearing).
`run_action` samples it before `build_plan`; `dispatch_one` checks it after acquiring its permit
and records a device still queued when the session ended as `Skipped` ("not sent") instead of
POSTing it; and `append_jobs` re-checks it under the jobs lock, refusing the batch so `run_action`
returns an error instead of the batch. All of these used to read the tenant only at store time,
after the dispatch, so a sign-out mid-batch kept POSTing the queued devices and landed the
departed session's jobs in the new one, where the poller resolved them against the new session's
API and invalidated its caches. The per-device `action:progress` emit is gated the same way
(`dispatch::device_progress`): the frontend merges each event's rows into a Jobs list that
`clear_session()` has already handed to the next session. The refusal is
`UiError::coded(ERR_PARTIAL_DISPATCH, …)`. The frontend shows it as a toast. It never keeps it in
the dialog, because the dialog's Re-plan would send to devices that already acted, and the dialog
has usually closed anyway. The Jobs tab's
**Clear finished** is `clear_job_history`. It drops only settled rows and does not end the
session. It used to empty the whole list, and since the poller reads its work from that store,
in-flight jobs were never polled or closed in the audit log again. Keeping them makes "not
applied" in `settle_tick` mean exactly "removed by the session's end", which is what makes its
close exactly-once (below).

The same check also runs **before every attempt of the POST**, retries included. The dispatch
client is `state.api.with_send_guard(guard)`, and `send_with_retry` asks the guard for an
`ActOnce` request after it has the token. A guard that refuses says why, and the request fails with
that `api::SendRefused`, whose reason the job records as `Skipped` ("not sent: …").
`dispatch::send_guard` is the only copy of the check: the session here, plus the
Patch actions switch and the [maintenance window](#the-maintenance-window). `device_progress` asks
the session alone, since a device either of those stopped is still this session's to show.

A 429 parks a POST for up to 61 s per retry (the capped `Retry-After` plus jitter), plus any pause
another request's 429 has set, and a 401 re-sends at once, each time reading the token live from
the shared `AuthState`. Before this, a sign-out and another operator's sign-in during that wait
re-sent the departed session's action under the new operator's grant, and a tenant switch sent it
to the old instance with the new grant. Every earlier attempt was a definite rejection, so "not
sent" is accurate. A tenant switch is now caught one step earlier, for reads too: the token itself
is bound to the URL's tenant, and an `ActOnce` request stopped that way also fails with
`SendRefused`, as a session that ended
([api-client.md](./api-client.md#a-429-pauses-the-whole-client-and-each-attempts-token-is-bound-to-the-urls-tenant)).

**Residual window:** the guard is asked once per attempt, before `send()`. A session that ends
after that check and before the request reaches the server still sends that one attempt. It
uses the token and URL read under the departed session, so it acts with that session's own
authority. The same instant exists for a window that closes or a switch turned off. Nothing can
close that gap from the client side.

The poller takes the session from `pending_jobs` alongside the rows, and `settle_tick` applies
under it: `apply_job_updates` returns the ids it applied, and only those are emitted. A tick that
spans a sign-out used to emit the old rows, which the frontend merged into the next operator's Jobs
tab. Invalidation follows the *read*, not the row. It happens when the row was applied or the
tenant is unchanged: after a same-instance sign-in the device really did change, and the next
session's caches hold that same fleet. It never happens across a tenant switch, where the verdict
came from the other instance and the caches belong to it. The tick writes a closing audit record
only for an **applied** row, labelled with the session's instance and client id (not Settings
read now). The Jobs tab's Clear keeps unsettled rows, so a row that is not applied after its
append was removed by the session ending. That means `clear_jobs` already closed it as
unresolved.

Between the opening record and the close a job has one more: `AuditEntry::sent`, written once per
batch as `dispatch_batch` returns, for every job NinjaOne accepted ("sent: accepted…") or may have
("sent, outcome unknown: <why>"). Without it "dispatching" could not tell an accepted request from
a device still queued or a crash, and the reason for an `Unknown` lived only in memory. The app's
exit (`RunEvent::Exit` in `lib.rs`) runs `AppState::close_for_exit` and writes its closings
synchronously, so closing the window mid-run leaves a close too. Job and batch ids are seeded from
the clock at launch (`job_seq`), because the log joins a job's records by them across launches.

**Every opening "dispatching" audit record gets a close**, even when the session ends first. The
close is `AuditEntry::unresolved` ("unresolved: session ended before the outcome was known", with
no activity id or exit code) in three places, so each job gets at most one. `clear_jobs` returns one
for each unsettled row it drops, and the async callers write it off the runtime. Every tenant
switch runs `clear_jobs`, so this also covers a tick that spans a switch. `run_action` writes one
for each unsettled row of a batch refused at `append_jobs`. A tick racing a sign-out closes the
job exactly once either way. If the tick applies first, the row is terminal and `clear_jobs` skips
it. If the clear runs first, the row is not applied and the tick writes nothing.

The third place is the app's exit. `run_action` stores a batch only when all of it has returned,
so `clear_jobs` cannot see one still dispatching, and a quit used to leave each of its devices at
"dispatching", sent or not. `state/dispatching.rs` lists the batch from its opening records until
`take_over_batch` moves it to the job store: a device is queued, sending (marked by
`send_if_current` once it holds its permit and passed its checks) or reported. `close_for_exit`
ends the session, which stops queued sends, and then closes each device by where it was: queued is
"not sent: the app closed…", sending is "unresolved: the app closed while the request was in
flight…", reported and still awaiting a verdict is the usual unresolved close, and reported as
`Failed` or `Skipped` was closed by its own task. The registry then refuses to mark a send, so a
device recorded as not sent is not sent afterwards, and tells late tasks their record is closed.
It holds the registry lock across both steps and `take_over_batch` does the same, so a quit at the
hand-over finds the batch in one place only. A sign-out or tenant switch does not read the
registry: `run_action` outlives it and closes the batch itself.

**NinjaOne v2 has no script-output endpoint.** A job resolves from `/activities` only, so surface
the exit code plus the activity/series correlator.

## Resolving a dispatched action from `/activities`

`/jobs` is never a resolution source. It lists only what is in flight, and a job leaving it says
nothing about how it ended. The app reads it only for the live job status display
(`commands::live_jobs`). That display polls about every 30 seconds while the window is visible
and NinjaOne reports something running, doubling the wait for each empty read in a row up to two
minutes (`util::idle_wait_ms`; a new result or a dispatch from the app resets it — not gated on a
dispatch, because the display exists to show jobs NinjaOne runs on its own), backs off for five
minutes after a failure, and shows only patch-ops job
types (`PATCH_OPS_JOB_TYPES`) on the current result's devices. A `jobStatus` that means finished
is dropped. The dispatched-job poller below is untouched by it.

The read is narrowed to the result's scope when the `df` grammar can spell it
(`QueryScope::device_df`, the same organization/location/role clause the install history sends):
each job carries a whole node record, and the whole tenant's list used to be downloaded on every
poll and cut down afterwards. The join against the result's devices is unchanged, so a clause
NinjaOne drops costs the saving and nothing else. The spec declares `df` on `/jobs` without saying
what grammar it takes there, so a `400` to a filtered read is answered by reading the list
unfiltered and not sending a filter again this launch (`live_jobs::scoped_running_jobs`,
`AppState::jobs_df_refused`) — the display must not go dark over an optimization.

Three fields decide a job's fate and the spec gives them different jobs: `statusCode` is the
enumerated lifecycle (`STARTED`/`IN_PROCESS`/`COMPLETED`/`CANCELLED`/`BLOCKED` for scripts,
kind-prefixed codes for the native actions — see below), `status` is
free-text "Status description" with no enum, and `activityResult` is the outcome
(`SUCCESS`/`FAILURE`/`UNSUPPORTED`/`UNCOMPLETED`/`MISSED` — the spec's whole enum, per the digest,
with no description for `MISSED`; it and any other value a tenant sends read as a failure). `Activity::lifecycle()`
prefers `statusCode` and falls back to `status`; `Activity::outcome()` takes the verdict from
`activityResult` first, so a `COMPLETED` activity carrying `FAILURE` is a failed job. The exit code
comes from `data` (the spec's untyped bag), with `result` kept as an alias — reading only `result`
meant `exit_code()` always returned `None` and every job reported "Completed, no exit code".

### Native actions write their start and end as separate activities

A native scan, apply or reboot never moves one activity from `STARTED` to `COMPLETED`. NinjaOne
writes a new activity per step with a kind-prefixed code from the spec's `statusCode` enum:
`PATCH_MANAGEMENT_APPLY_PATCH_STARTED`, a `PATCH_MANAGEMENT_INSTALLED` or `…_INSTALL_FAILED`
per patch, then `PATCH_MANAGEMENT_APPLY_PATCH_COMPLETED` (scans, software and `SYSTEM_REBOOTED`
likewise). The matcher knew only the bare codes, so the third tier bound an apply to whichever
`PATCH_MANAGEMENT` activity came first, which never turned terminal, and every apply read
"Timed out" after 45 minutes. Now:

- `model::NATIVE_END_CODES` are terminal; the completions succeed unless `activityResult`
  says otherwise, and `PATCH_MANAGEMENT_FAILURE` fails the run. A per-patch `…_INSTALL_FAILED`
  ends nothing.
- `is_run_code` limits the third tier to bare lifecycle codes and the kind's own start/end
  codes, so a per-patch row, an approval or a scan never binds an apply.
- A job bound to a run's start moves to the run's end (`end_of_run`): the same series uid, or
  the earliest unclaimed end of that kind after the start. The settled job reports the end's
  activity id. A script bound to its own activity id with no series uid is unaffected.

`actions::tests::a_native_apply_settles_on_its_completion_activity` pins it with the vendor's
codes; every earlier fixture used a bare `COMPLETED`, which is why this went unseen.

### One read per device per tick

`poller::feed_reads` plans a tick's `/activities` reads **per device**, floored at the earliest
pending dispatch on it (less the 5 s skew allowance), and `resolve_pending` hands every job on
that device the same list. It used to be one read per *job*, so a device carrying a scan, an
apply and a reboot was asked for the same feed three times a tick. Correlation still runs in
`pending` order with `claimed` threaded through, so two jobs on one device never bind the same
activity; `commands::actions::tests` pins both with wiremock. The third tier is first-in,
first-out: the earliest unclaimed match at or after the job's own floor. `pending` is oldest
first, so it used to pair the oldest job with the *newest* activity, and an OS then a Software
remediation sent seconds apart (both `SCRIPTING`) each reported the other's verdict
(`actions::tests::two_remediations_on_one_device_each_take_their_own_verdict`). What a job binds
in that tier is claimed even when the job keeps an id its dispatch returned and the feed does not
show; that id is not overwritten, so tier 1 still wins once the feed catches up. The reads themselves are bounded:
at most `MAX_FEED_READS_IN_FLIGHT` (8) are in flight per tick. They used to be spawned all at
once, so a 500-device batch put 500 GETs on the wire every 15 s and a 429 parked them all on
the same `Retry-After`. The bound is a constant, not the "Dispatch concurrency" setting, so
lowering that setting to send cautiously does not also slow every status check.

Each read is also small. It asks for 50 rows (`ACTIVITY_FIRST_PAGE_SIZE`) and repeats at 500
only when that page is full and its oldest row is still inside the window
(`api::activities::window_may_be_cut_short`), and every row's `data` bag stays raw JSON until
`Activity::exit_code` parses the one a job settles on. Every read used to ask for 500 rows and
build a `Value` tree of each, so a 500-device batch moved up to 250 000 activities every 15 s
for rows that were almost all discarded.

The wait between ticks **widens with the age of the youngest pending job**
(`poller::next_poll_interval`): 15 s for its first 5 minutes, 30 s to 15 minutes, then 60 s. It used
to be 15 s whatever the age, so a 500-device batch cost 500 reads a tick for up to 45 minutes, long
after the quick results were in; a job that runs the full 45 now costs about 70 reads instead of
180. The youngest job decides because one tick reads every device, so a new batch brings everything
back to 15 s. The poller sleeps in 15 s steps and asks again after each whether a tick is due, so a
batch dispatched while older jobs are on the 60 s cadence does not wait it out, and an empty pending
set still ends the task within one step. The price is up to a minute of latency on a long install's
verdict.

The wait also **backs off after failed reads**: `resolve_pending` returns how many feed reads
failed, and `poller::failure_backoff` doubles its wait after any failure, up to 60 s, and resets
to 15 s on the first clean tick. The longer of the two waits applies, never over
`MAX_POLL_INTERVAL` (60 s), so a new batch does not speed the reads up into an outage. A read
error is swallowed per device, since it says nothing about the job, so with a flat interval an
outage or a rate limit had the poller re-send every device's read every 15 s for up to the
45-minute timeout, adding load to the API that was failing. The backoff only costs up to a minute
of latency on a verdict.

**A job times out on a successful read, not on a failed one.** Past the 45 minutes, `advance_job`
settles a job as `TimedOut` when the feed was read and does not show its end. A failed read used to
do the same, and the deadline is wall clock, so a computer that slept through it timed every job
out on its first read after waking, before the network was up, and a terminal row is never polled
again: the results sat in the feed unread. `poller::hold_unread` now keeps such a job for
`MAX_OVERDUE_READ_FAILURES` (15) failed ticks in a row, and the next failure ends it, so a feed that
never comes back cannot keep a job (and the poller) going forever. The count is in ticks because time
asleep would use up a wall-clock allowance. It lives with the poller task like `confirmed_series`,
and a successful read clears it.

How long that lasts depends on the batch. A failing tick is not just its 60 s wait: each read is
retried after 2, 4 and 8 s, 8 reads run at once, and the tick ends when all have finished. While
NinjaOne answers 5xx that is about 16 s per 8 devices, so roughly 20 minutes in all for a few
devices, over an hour for 100 and more than four hours for 500, and longer when connections hang
instead of failing. The jobs show Running, and their closing audit records are not written, until
then.

That floor is only as good as `dispatched_ts`, so a job's dispatch time is taken once it holds
its permit and has passed the session check (`dispatch::send_if_current`), as its POST goes out.
It used to be taken before the wait. With 8 permits, a 45 s request timeout and up to 500
devices, the tail of a batch could queue for minutes, and that time came off the 45-minute job
timeout and pulled the floor back far enough for the third-tier heuristic to bind an activity
older than the send. The opening "dispatching" audit record is still written before the wait —
by `dispatch_batch`, for every device in one pass, before any task is spawned: one write per
device before its own wait used to open the log up to 500 times at once on the blocking pool.
A task that panics before reporting leaves its device an `Unknown` job (`dispatch::fill_unreported`),
so the row exists, the poller resolves it like any other ambiguous send, and its opening record
gets its close. It is dated from the batch start, since its turn is unknown and a later floor
could exclude a send that did happen — so its 45-minute timeout and third-tier floor run from
then, the queue-time trade-off a normal job avoids, paid only by a panic. `resolve_pending` hands back only the
rows a tick moved; every pending row used to be re-applied and re-emitted each 15 s.

A read is narrowed with the documented `seriesUid` parameter only when the device has exactly one
pending job **and** that job's series uid has already been seen on an activity in its feed
(`confirmed_series`, held by the poller task). A dispatch response's uid alone is not proof:
`parse_dispatch_response` takes a bare `uid` as a last resort, which may be an echoed script uid
no activity carries, and a read narrowed to it would starve the job until its timeout. The device
`df` is always sent too, so `seriesUid` only ever narrows — a tenant that ignored it must not widen
the read to the fleet.

### `newerThan` is an activity ID, not a timestamp

The dispatch-time floor is applied **client-side** in `api::activities` against `activityTime`.
Sending a Unix timestamp there asked for activities newer than an id beyond any real one, so the
feed came back empty every poll — and an empty feed reads as "the feed lags", so every dispatch
resolved by timeout instead. The endpoint's date parameters are `after`/`before`, whose format the
spec never states; don't guess.

### The activity-type filter must list what the native endpoints emit

`scan`/`apply`/`reboot` return no correlator, so the third-tier heuristic is their only path to
resolving, and `is_action_activity(kind, type)` accepts only what *that kind* emits: an OS
scan/apply `PATCH_MANAGEMENT`, a software one `SOFTWARE_PATCH_MANAGEMENT`, a reboot `SYSTEM`, and
every script-running kind `SCRIPTING` (the spec's value; `SCRIPT` is not in the enum but is kept
anyway) or the `ACTION`/`ACTIONSET` pair for a built-in. It used to be one list for every kind,
including `CONDITION_ACTION`/`CONDITION_ACTIONSET` and `SCHEDULED_TASK` — NinjaOne's own policy and
scheduler runs — so a condition firing after a dispatch, an unrelated `SYSTEM` event, or a
software apply could resolve a job with somebody else's verdict.

## The audit log redacts credentials in every shape a script takes them

The log's operator-typed fields (`parameters`, `runAs`, `reason`) are `audit::Redacted`, whose only
constructor runs the redaction below; `parameters` was a plain string the one dispatch site remembered to redact, so a second
construction site that forgot would have written the credential with nothing to stop it.

`audit::redact_parameters` redacts the value of a sensitive `key=value`, a sensitive `-Flag value`
pair, and PowerShell's inline `-Password:value` (`:` is a separator as well as `=`; it used to be
read as one bare flag, so the credential was written verbatim and the *next* token redacted
instead). A quoted value is redacted through its closing quote — split on whitespace,
`-Password "a b"` is several tokens — and an unterminated quote swallows the rest of the line.

What follows a bare sensitive name is its value unless it reads as the next parameter's name
(`audit::reads_as_name`: `-` or `--`, a letter, then only letters and inner hyphens). Every token
starting with `-` or `/` used to count as a name, so a base64 key (`-StorageKey /abc==`) and a
generated password (`-Password -s3cret!`) went to disk verbatim, while `-Password -Verbose` still
has to stay readable. `/name` is a name only after a name that was itself written with `/`. A
token swallowed this way is still judged by its own name, so `-Password -Key1 x` redacts `x` too.
Three more shapes keep the debt open past the first token:

- **an auth scheme** (`audit::AUTH_SCHEMES`): in `-Authorization Bearer x` and
  `Authorization=Bearer x` the word is redacted and the credential is the token after it;
- **a separator on its own**: `-Password = x`, and `password = x`, `password =x` or
  `"password" : "x"`, where the separator is what makes a bare word a name;
- **a bracketed value** (`-Password (ConvertTo-SecureString "x" -AsPlainText)`, `password=$(…)`,
  `@{…}`): redacted through its balanced close, brackets inside quotes ignored, and like a quote
  the rest of the line when it never closes. A sensitive name *inside* it (`@{Password="x"}`) is
  part of the value and owes nothing: judged as a name, its quote swallowed the rest of the line.
  Only what is glued on behind the close (`(x);token= y`) is judged.

A name is sensitive when, lowercased with punctuation dropped, it *contains* `pass`, `pw`, `key`,
`cred`, `secret`, `token`, `authorization`, `bearer` or `connectionstring`, or *ends with* `auth`
or `sas`, unless the whole name is a known benign one (`passthru`, `registrykey`, `regkey`,
`subkey`, `keypath`, `bypass`). The rule is never to redact less than before: `key` and `pass`
stay substrings because `-Key1`, `-StorageKeys` and `-AdminPass2` are credentials, and ordinary
flags they catch are exempted one whole name at a time. `auth` is a suffix so `-Author` and
`-Authentication Kerberos` survive.

The key/value split stops at the first `=` or `:`, so a credential can sit *inside* a value
whose own key is innocent: `conn=Server=a;Password=x`, `/p:Password=x`, `https://user:pass@host`
(keyed on `https`). Every token that is not already redacted is also scanned for URL userinfo
(the password after `user:` is redacted; userinfo with no `:` is a token standing in for the
user name and is redacted whole) and for segments cut at `;`/`&`/`?` and at `,`/`{`/`[`
(`audit::SEGMENT_SEPARATORS`). A segment's first name may end at `=` or `:`, and every later name
up to an `=` is judged too (`conn=Pwd=x` is `conn` then `Pwd`); after a `?`/`&`/`;`, `sig` (a SAS
signature) counts too. The `,`/`{`/`[` cuts are what reach a compact list or JSON object whose
entries are `name:value`: segments used to be cut only at `;`/`&`/`?`, and only a first name ends
at `:`, so `-Config {"user":"svc","password":"x"}` and `user:svc,password:x` were written with
everything after the first entry verbatim. A value that is only `=` is base64 padding and is
left alone. When such a
redaction lands inside a quoted run — opened by this token or by an earlier, unredacted one
(`-Conn "Server=a; Password=a b"`), or sitting on the key itself (`"Pwd=a b;Server=x"`) — the
rest of the run is swallowed through its closing quote. A segment with an empty value
(`conn=a;Password= x`, `user:svc,password: x`) owes the next token, as `-Password x` does, and a
quoted flag name (`"-Password" x`) is still a flag.

Redaction is by name, so some shapes reach the log as typed:

- a positional credential (`Set-Thing hunter2`, or a bare `password hunter2` with no flag
  marker or separator) carries no name the scanner can judge;
- a value of only letters after a dash (`-Password -hunter`) cannot be told from `-Verbose`;
- `user:pass@host` without a `scheme://` (`-Remote user:pw@host`, `-u user:pass`) is not
  recognised as userinfo;
- a URL password containing an unencoded `/` ends the authority early, so the `@` is never seen
  (`https://u:p/ss@h`); percent-encoded passwords are fine.

Scripts that take a secret should take it as a named parameter.

### The log rotates, and nothing in it is ever deleted

The log used to grow without bound, and the Jobs tab's audit trail read every byte of it, and of
the legacy file, on each visit, to keep 500 records. Past 8 MiB (`audit::ROTATE_AT_BYTES`) the live
file is now moved aside as `action-audit-YYYYMMDDTHHMMSS.jsonl` and a fresh one started. The move
is a hard link plus an unlink, never a rename onto a name. `hard_link` refuses an existing name,
so a second app instance rotating in the same second takes the next name (`…-1.jsonl`) instead
of overwriting the first, and a record appended through a handle opened before the move still
lands in the generation. Appenders in one process are serialized by a lock, because rotation moves
the file.

`commands::diagnostics::read_audit_tail` reads the live file and then the generations, newest
first, and stops as soon as it holds the tail. Rotation is by time, so an older generation can't
hold a newer record. The legacy file is read last, and only while the tail is still short.

Each record carries the `instance` it was sent to, and `AuditRecord` reads it back. The Jobs
tab's audit trail adds an Instance column only when its records name more than one
(`util::audit_spans_instances`): one log serves every tenant an MSP operator switches between,
and without it two tenants' dispatches read as one history.

The opening record also says **who a script ran as and why a server was restarted**: `runAs` is the
identity the plan resolved and the token bound, not what Settings says now, and `reason` is the
reboot's stated reason. The log used to hold neither, so it could not answer an incident review's
first two questions. Like `windowOverride` they are written only when there is something to write
(`runAs` for a script-running kind, `reason` for a reboot; a reason left over in a script's request
was never sent, so it is not recorded), and a line without them still reads. The Jobs tab shows them
under the action (`util::audit_run_note`). Every record is built in `audit.rs`: `AuditEntry::opening`
takes what only an opening record carries as `audit::Opening`, and the others derive from `closing`.

A torn append (a crash, a full disk) used to cost more than its own record:

- The reader read each file as one `String`, so one byte cut inside a multi-byte character (a
  device named "Café") failed the read, and the tab showed no history at all. Lines are now split
  as bytes and decoded one at a time, lossily.
- The torn record had no newline, so the next append ran on from it and the reader lost that
  whole record too. `write_records` now starts a fresh line when the file does not end with one.
