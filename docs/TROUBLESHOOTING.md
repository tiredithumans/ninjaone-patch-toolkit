# Troubleshooting

Common issues and how to resolve them. If none of these fit, open an issue with the
app version and (for sign-in problems) your **Region/Instance** and whether the API
client is **Native** or **Web**.

## Sign-in

### Sign-in hangs / the browser tab never returns to the app

The PKCE flow finishes by redirecting your browser to a **loopback** URL the app is
listening on — `http://127.0.0.1:<callback port>` (default **11434**). A hang almost
always means that callback never arrived. Check:

- **Port conflict.** Something else is already bound to the callback port, so the app
  couldn't start its listener. Change **Settings → Callback port** to a free port. For
  a **Web** client this must also match the registered redirect URI exactly (see below).
- **A firewall / security tool blocking loopback.** The redirect is local-only
  (`127.0.0.1`), never outbound — allow the app to listen on the callback port.
- **You closed the browser tab before it redirected.** Start **Sign in** again and let
  the "Login successful" page load fully before closing it.

### Sign-in says the browser could not be opened

The computer has no default browser, or it failed to start. Set one in the operating system's
settings, then start **Sign in** again.

### Sign-in reports a 404

NinjaOne didn't recognize the Client ID **at that host**. A Client ID is only valid on
the NinjaOne instance it was created on. Fix:

- Set **Settings → Region/Instance** to the exact host you sign in to NinjaOne at — the
  host in your browser's address bar, e.g. `https://us2.ninjarmm.com`. `us2` ≠ `eu` ≠
  `app`; the wrong region 404s.
- Confirm the API client is an **Authorization Code** app (Native or Web), **not** a
  client-credentials / machine-to-machine app — those have no authorization-code flow,
  so the sign-in page 404s.

### "instance URL must use https://"

The instance URL must be `https://` (cleartext would carry OAuth tokens, codes, and the
client secret in the open). `http://` is accepted **only** for `localhost`/`127.0.0.1`
when testing against a mock server.

### Native vs Web client / "redirect URI mismatch"

- **Native** (public) clients have **no** secret. NinjaOne registers the redirect as
  `http://127.0.0.1` and accepts any port, so the **Callback port** can be anything free.
  Leave the **Client Secret** blank.
- **Web** (confidential) clients **do** have a secret, and the redirect URI must be
  registered **exactly** as `http://127.0.0.1:11434` — `127.0.0.1` (not `localhost`), no
  trailing slash, and the port must match **Settings → Callback port**. Paste the secret
  into **Settings → Client Secret**.

### Sign-in succeeds but later calls fail with "possible CSRF" / state mismatch

The browser returned a different `state` value than the one the app generated for this
sign-in. Start sign-in again from the app (don't reuse an old/bookmarked authorize URL).

## Data & export

### "Run a query before exporting."

Export reads the **last successful query's** cached result. Run a query first; if you
just signed out or changed the instance, the cache is intentionally dropped (so an export
can't write a previous tenant's rows) — run a fresh query.

### A FAILED-status query returns nothing

`Failed` and `Installed` are install **results**, sourced from the patch-install history
endpoints over the **install window** (Settings → *Install window (days)*), not the
current-patches feed. If a `Failed` query is empty, widen the install window or confirm
there were install attempts in that window.

### Location names are blank in the rows

Locations are optional labels. If the locations fetch failed, rows still render but omit
the location name (the failure is logged as a warning, not surfaced as an error). Re-run
the query; a persistent blank suggests the locations endpoint is unreachable for your
instance/permissions.

### Within SLA % or Fully patched % looks wrong, or devices are missing

Open **How these numbers are calculated** on the Compliance tab; it states the rules
the numbers on screen were computed under. In short:

- **Counted devices** are online Windows, macOS and Linux devices in the selected scope.
  Offline devices (their patch records may be out of date) and devices NinjaOne cannot patch
  are left out; the line under the headline says how many. An organization whose devices are
  all left out is named under the table rather than shown with a row.
- **Within SLA** (the headline): a counted device with no pending patch older than its
  severity's SLA window. A patch's age counts from NinjaOne's release date for it or from when
  it was first seen, whichever is earlier; a patch with neither date counts as past SLA. **Fully patched**: a counted device with no pending patch at all.
  Fully patched is never higher than Within SLA.
- **Pending** is anything NinjaOne has not marked Installed or Rejected — awaiting approval,
  approved, failed or with no status.
- A severity with **No SLA** (Settings → Patch SLA; Optional by default) never counts as past
  SLA, but its patches still stop a device being fully patched.
- **First seen** is the earlier of NinjaOne's record date and when this app first saw the
  patch. The app's record starts with your first query on this version, so ages build up from
  there; the "First seen" line says how many patches it dated.
- Only the patch families the query fetched are counted (the **Type** filter).
- A change to the SLA policy applies from the next **Run query**; the result on screen keeps
  the policy it was computed with.

## Patch actions

### The action buttons are greyed out

The bar under the tabs says which of these it is:

- *"Patch actions are disabled"* — switch them on in **Settings → Patch actions**.
- *"Your NinjaOne sign-in is read-only"* — choose **Re-authorize**. Enabling the feature
  changes only what the **next** sign-in asks for; the OAuth refresh grant never re-sends
  the scope, so your existing grant stays read-only until you consent again.
- *"Couldn't confirm your sign-in grants the Management scope"* — your tenant issues an
  opaque access token, so the app can't read the granted scope. Re-authorize to be sure.
- *"Patch actions run only in the desktop app"* — you're in the hosted web demo.

### Everything 403s after re-authorizing

The **`Management`** scope isn't enabled on the API app itself. Add it in NinjaOne under
**Administration → Apps → API**, then re-authorize again. If NinjaOne rejects the sign-in
with `invalid_scope`, that is the same cause.

### "Device is not applicable for os apply"

NinjaOne returned 400 for that device: it has no approved OS patches waiting, its patch
policy doesn't cover OS patching, or the agent doesn't support it (common on non-Windows
node classes). Run **Scan OS** first, re-query, and check the device actually has pending
patches.

### "Apply selected" is blocked: the script declares no `kbAllowList` or `productAllowListB64`

The library entry has to declare the variable the selected patches are sent in, or the script
could ignore the list and install everything it finds. Add it to the script in NinjaOne (see
[Importing into NinjaOne](../remediation/README.md#importing-into-ninjaone)), then plan the action
again.

### The script ran but nothing was installed

Check the exit code in the **Jobs** tab, which shows its meaning beside it for an "Apply selected"
job. Exit **1** usually means the script never received its parameters: the library entry's script
variables (`kbAllowList` or `productAllowListB64`, plus `rebootBehavior` and `dryRun`) are missing
or aren't **String / Overridable**.

With the reference scripts in [`remediation/`](../remediation/README.md#exit-codes), each exit
code means something specific:

- **1**: bad or empty input.
- **2**: none of the listed KBs is offered to the device. For software: every listed title is
  either missing from the script's `Get-ProductPackageMap` table or not installed. The
  `NOT OFFERED` lines in the NinjaOne activity name the table key to add.
- **3**: at least one KB or product failed, is hidden, or wasn't offered.
- **4**: a restart is pending and `rebootBehavior=Never` held it back. For OS patches it may have
  been pending before this run.
- **5**: the Windows Update Agent or elevation failed. For software: `Microsoft.WinGet.Client`
  couldn't be installed, loaded or run. Running as SYSTEM without PowerShell 7 on the device is
  the usual cause: install PowerShell 7 there, or set **Run as** to a Windows credential (see
  [which Run as to use](../remediation/README.md#which-run-as-to-use)).
- **10**: a customized software script's install hook reported that it has no install
  mechanism. The shipped script never exits `10`.

Also confirm the IDs in **Settings → Patch actions** point at the library entries you imported
from `remediation/`: the toolkit binds by numeric **ID**, so a similarly named library script
under another ID is never the one that runs.

### A job is stuck on "Running"

The poller reads `/activities` every 15 seconds at first, every 30 seconds once the newest job is
5 minutes old and every minute after 15, and gives up after 45 minutes. A device that
is offline, or a long install, will sit in *Running* until then — that is expected, not a
hang. If NinjaOne cannot be reached when the 45 minutes are up, the job stays in *Running* through
15 failed checks in a row and says *Timed out* at the next one. That takes about 20 minutes for a few
devices and can take hours for a batch of hundreds, because every failed check retries each device.
Hover the status to get the NinjaOne activity/job ID and look the run up in the
console; the v2 API exposes no script output, so that is where the detail lives.

### Every "Apply all" job ends "Timed out"

Before the fix in this release, the toolkit didn't recognise the codes NinjaOne uses to report a
finished patch scan, apply or reboot, so those jobs waited the full 45 minutes and then said
*Timed out* even when NinjaOne had finished them in minutes. Rows already in the Jobs tab keep
their old status; check the device's activity feed in NinjaOne for their real outcome.

### A job says "Unknown"

The dispatch request timed out **after** the body was sent, so NinjaOne may or may not have
queued it. The toolkit deliberately does **not** retry these — a replay could install or
reboot twice. Check the device's activity feed in NinjaOne before dispatching again.

### An action was refused as "not confirmed"

Confirmation tokens are single-use, expire after five minutes, and are bound to the exact
device set and parameter string that was planned. Changing the selection (or leaving the
dialog open too long) invalidates the approval. Re-open the action and confirm again.

## Credentials & storage

- The **refresh token** and optional **client secret** live in the OS keyring (Keychain /
  Credential Manager / Secret Service) — never in `settings.json`. If the OS keyring is
  locked or unavailable, sign-in/refresh can fail; unlock it and retry.
- `settings.json` holds only **non-secret** config (instance URL, client id, ports,
  windows, presets, patch-action guardrails). Deleting it resets those to defaults — including
  turning patch actions back off — and it never holds a token.
- `action-audit.jsonl` sits beside it and records one line per dispatched action, written
  before the request goes out and again when it settles. Script parameters that look like
  credentials (`*pass*`, `*secret*`, `*token*`, `*key*`) are redacted; tokens are never
  written there. The **Jobs** tab renders it under *Audit trail*, so it can be read without
  leaving the app; deleting the file discards that history.
- `logs/` holds the rolling daily log files (seven days kept), and **Settings → Open
  diagnostics folder** reveals it. Attach the relevant day to a bug report. `RUST_LOG` still
  raises the level for anyone running the binary from a terminal. It lives in the app's
  *local* data directory, with the first-seen record, the run snapshots and `exploit-data/`
  (Local AppData on Windows, `~/.local/share/…` on Linux; the same folder as `settings.json` on
  macOS); an install that kept them beside `settings.json` moves them there on first launch, and
  keeps using the old place if a folder cannot be moved.

> **Upgrading from 0.13.5 or earlier?** `action-audit.jsonl` used to be written to a
> *different* config directory than `settings.json` (`ninjaone-patch-toolkit` rather than
> `io.github.tiredithumans.NinjaOnePatchToolkit`), despite the docs saying otherwise. New
> records go beside `settings.json`; the old file is still read, so the **Audit trail** view
> shows history from both.

## Build & run (contributors)

- Needs Rust **1.100** with the `wasm32-unknown-unknown` target (pinned in
  `rust-toolchain.toml`), `just`, `trunk`, and the Tauri CLI. Trunk fetches the
  `wasm-bindgen` CLI matching `web-rs/Cargo.lock` on its own, so no separate
  `wasm-bindgen-cli` install is needed.
- On Linux, install the webview deps (`libwebkit2gtk-4.1-dev`, …) — see the CI workflow
  for the exact list.
- `just dev` builds the backend and auto-starts `trunk serve`; a backend-only compile
  needs a frontend `dist` to exist (the `tauri::generate_context!` macro reads it at
  compile time), which `trunk` produces.

See also the [README](../README.md) (setup) and [SECURITY.md](../.github/SECURITY.md)
(security model).
