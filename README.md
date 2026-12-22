# NinjaOne Patch Toolkit

[![CI](https://github.com/tiredithumans/ninjaone-patch-toolkit/actions/workflows/ci.yml/badge.svg)](https://github.com/tiredithumans/ninjaone-patch-toolkit/actions/workflows/ci.yml)
[![CodeQL](https://github.com/tiredithumans/ninjaone-patch-toolkit/actions/workflows/codeql.yml/badge.svg)](https://github.com/tiredithumans/ninjaone-patch-toolkit/actions/workflows/codeql.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Live demo](https://img.shields.io/badge/live%20demo-online-2ea44f?logo=github)](https://tiredithumans.github.io/ninjaone-patch-toolkit/)

A native desktop toolkit (Rust / Leptos / Tauri 2) for patching‑operations teams. It
authenticates to the NinjaOne Public API with **OAuth 2.0 + PKCE**, filters the fleet,
lists individual patches per server, and exports to Excel.

![NinjaOne Patch Toolkit — sample data in the live web demo](docs/images/screenshot.png)

> **[▶ Try the live web demo →](https://tiredithumans.github.io/ninjaone-patch-toolkit/)** — the full UI
> with sample data, right in your browser (no install, no sign-in). Press **Run query** to list the
> sample patches and try the filters. Live NinjaOne queries and Excel export need the native backend,
> so they're disabled in the hosted demo.

## Features

- **PKCE OAuth 2.0** against `/ws/oauth/authorize` + `/ws/oauth/token` (S256, loopback
  redirect). Read‑only scope `monitoring offline_access` by default; `management` is added
  only when you switch on **Patch actions**. Refresh token stored in the OS keyring; the
  client secret is optional (Native app registrations have none).
- **Advanced filtering** — Organization, Location, Device Role, Device Group, and OS Type.
  OS Type is both the coarse NinjaOne node‑class facet and a granular OS‑name substring
  filter; both are matched client‑side against the device inventory (NinjaOne's patch queries
  ignore `class` in `df`). Device Group membership (NinjaOne saved searches) is read fresh on
  every query.
- **Per‑server patch listing** by **type** (All / OS / Software) and **status**
  (Pending / Approved / Rejected / Installed, plus Failed). Installed patches are pulled
  from the patch‑install history endpoints over a configurable window.
- **Excel export** (`.xlsx`) — a **Patches** detail sheet (continued on “Patches (2)”, … past
  Excel’s row limit), **Compliance**, **Compliance by OS**, **Devices** (every device in scope,
  offline and non-patchable ones labelled), **Needs Reboot**, **Patch Failures**, **Stuck
  Approvals** (devices not installing approved patches), **Worst Devices** (the most patches past
  SLA), **Offline Backlog** (offline devices with pending patches), **Time to Install** (days from
  first seen to installed), **Changes** (since the previous comparable run) and an **About** sheet
  recording when the data was fetched and which filters scoped it. Patches and About are always
  written, Changes whenever there is an earlier run to compare with, and the rest only when they
  have rows. Every sheet but About freezes its header row; Patches and Devices, the two meant to be
  sliced by hand, also get an autofilter.
- **Patching‑ops extras**
  - Install‑history export (what actually installed / failed) over a date window.
  - Reboot & failure views (devices pending reboot; `FAILED` patches).
  - Compliance & SLA aging — Within SLA % and Fully patched % per organization and OS with a
    device‑weighted fleet total, the urgent (Critical, Important, Security) backlog past SLA,
    and a definition behind every figure.
  - Saved filter presets and optional auto‑refresh with a visible countdown and Pause (it
    also waits while a dialog or Settings is open, or the window is hidden).
- **Operator comforts** — the results fill the window under one top bar (Run query, the data's
  age, Refresh, auto‑refresh, an **Export** menu, Settings and the ⋯ menu); keyboard shortcuts
  (below); a **Columns** menu to hide Patches‑table columns (remembered per machine; the Excel
  export still writes every column); **Copy view link** / **Open view…** in the ⋯ menu to hand a
  colleague the same filters, tab, grouping and sort (never the selection or any credential — a
  link from another instance warns before applying; the web demo keeps it in the URL); Light /
  Dark / System theme, also in ⋯; reduced motion honoured; the window reopens where you left it.
- **Exploit data** — Windows updates show how many CVEs they fix and are marked **exploited**
  when one of those is being exploited in the wild, per Microsoft's Security Update Guide and
  CISA's Known Exploited Vulnerabilities catalog. *By patch* and *By product* list exploited
  updates first, **Known exploited only** narrows the Patches and Failures tabs to them, and the
  export carries **CVEs** and **Exploited CVEs** columns. **Find CVE** on the Patches tab lists
  the devices in the current results still missing the update that fixes a given CVE (or a newer
  update that includes it). If you import scanner data into NinjaOne Vulnerability Management,
  each device's critical/high/medium/low counts appear in its details and on the Devices sheet.
  The data downloads in the background
  (about 250 MB the first time) and can be switched off in Settings.
- **Patch actions** *(opt‑in — see [Patch actions](#patch-actions))* — select patch rows and
  scan, apply, reboot, or run any script from the tenant's automation library, then watch
  each dispatch to a terminal state in the **Jobs** tab.

## Architecture

```
src-tauri/   Tauri 2 backend (Rust): auth (PKCE), NinjaOne API client, device↔patch
             join, xlsx export, IPC commands.
web-rs/      Leptos 0.8 (CSR) frontend, bundled by Trunk, talking to the backend over
             the global __TAURI__ invoke bridge.
```

Backend modules of note: `auth.rs` (PKCE + keyring), `api/` (client, pagination, lookups,
devices, patches, actions), `state.rs` (tenant‑stamped whole‑fleet + result caches),
`filter.rs` (`df` builder + client‑side facets), `rows/` (join → `PatchRow`, compliance,
SLA/severity/age rollups), `actions/` + `commands/actions/` (opt‑in device‑action
guardrails, dispatch and job polling), `export.rs` (`rust_xlsxwriter`), `report.rs`
(standalone HTML report).

## NinjaOne setup

Create an API client in NinjaOne: **Administration → Apps → API → Client App IDs → Add**.

- **Application Platform:** **`Native`** — a public client with no secret (recommended for a
  desktop app). The app also supports a **`Web`** (confidential) client if you'd rather use one
  with a secret.
- **Allowed grant types:** enable **Authorization Code** *and* **Refresh Token**. Authorization
  Code drives the interactive browser sign‑in; Refresh Token keeps you signed in without
  re‑authenticating every hour. (Don't pick a client‑credentials / machine‑to‑machine app — it has
  no authorization‑code flow, and the sign‑in page will 404.)
- **Scopes:** **`Monitoring`** (read‑only). The app additionally requests `offline_access` at
  sign‑in to obtain the refresh token. Add **`Management`** only if you intend to use
  [Patch actions](#patch-actions) — the app requests it solely when that feature is enabled.
- **Redirect URI:**
  - *Native:* not configurable — NinjaOne registers it as **`http://127.0.0.1`** and accepts any
    port (the app listens on `http://127.0.0.1:<callback port>`, default `11434`).
  - *Web:* register the redirect URI **exactly** as **`http://127.0.0.1:11434`** — `127.0.0.1`
    (not `localhost`), no trailing slash, matching the app's **Callback port**.

Copy the generated **Client ID** (and the **Client Secret** only if you chose `Web`).

> **Region/Instance must match your console.** The Client ID is only valid on the NinjaOne instance
> it was created on. In the app's **Settings**, set **Region/Instance** to the host you sign in to
> NinjaOne at (the host in your browser's address bar — e.g. `https://us2.ninjarmm.com`). If sign‑in
> reports a **404**, NinjaOne didn't recognize the Client ID at that host — re‑check the
> Region/Instance and that the Client ID belongs to a Native, Authorization‑Code app.

## Prerequisites

- Rust **1.100** with the `wasm32-unknown-unknown` target (pinned in `rust-toolchain.toml`;
  rustup installs both on first build).
- [`just`](https://just.systems) (`cargo install just`, or brew/winget) — the task runner
  every command below goes through.
- [`trunk`](https://trunkrs.dev) and the Tauri CLI (`cargo install tauri-cli`). Trunk
  downloads the `wasm-bindgen` CLI matching `web-rs/Cargo.lock` itself; no separate install.
- Platform webview deps (WebKitGTK on Linux; bundled on macOS/Windows).
- For `just verify` on macOS and Linux: `jq`, and OpenSSL 3 or newer (`brew install openssl`; the
  one that comes with macOS is not enough).

## Run

```sh
just dev          # launches the desktop app (Tauri auto-starts `trunk serve`)
# or, separately:
just web-serve    # frontend dev server on http://localhost:8080
```

On first launch open **Settings**, pick your **Region/Instance** (e.g. `us2`), paste the
**Client ID** (and Secret if applicable), then **Sign in** to complete the PKCE browser
flow.

Sign-in hanging, a 404, an empty export, or blank fields? See
[docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

### Keyboard shortcuts

Press <kbd>?</kbd> in the app for this list. Shortcuts are ignored while you type in a field,
while a dialog is open, and with Ctrl/Alt/⌘ held. None of them dispatches an action, exports,
or changes a device. The same window switches them off (<kbd>Esc</kbd> always works).

| Key | Does |
|---|---|
| <kbd>r</kbd> | Run the query |
| <kbd>1</kbd> – <kbd>6</kbd> | Switch results tab: Patches, Failures, Compliance, Needs Reboot, Trend, Jobs |
| <kbd>/</kbd> | Jump to the Search filter |
| <kbd>[</kbd> <kbd>]</kbd> | Previous / next page of the Patches table |
| <kbd>p</kbd> | Pause or resume auto-refresh |
| <kbd>?</kbd> | Show the shortcuts |
| <kbd>Esc</kbd> | Close a dialog |

<kbd>Ctrl</kbd> or <kbd>⌘</kbd> with <kbd>+</kbd>, <kbd>-</kbd> or <kbd>0</kbd> makes everything
larger, smaller or normal size again.

## Build & verify

```sh
just build        # distributable bundles (.dmg/.app, .msi/.nsis, AppImage)
just verify       # the Rust gates CI runs (format, lint, tests — both crates)
just test         # backend unit + wiremock integration tests
just coverage     # backend test coverage (cargo-llvm-cov) → summary + lcov report
```

**Platform support:** released macOS builds are **Apple Silicon (arm64) only** — there is no
Intel (x86_64) binary. Windows (.msi/.nsis) and Linux (AppImage) are x86_64. Building from
source works on any platform Tauri supports, including Intel Macs.

## Patch actions

Off by default. The toolkit is a read‑only reporting tool until you enable this in
**Settings → Patch actions**, and an install that never opens that panel keeps requesting
the read‑only scope.

**Enabling it:**

1. Add the **`Management`** scope to your API app in NinjaOne (**Administration → Apps →
   API**). Without it the write endpoints return 403.
2. Switch on **Patch actions** in Settings and save.
3. Choose **Re‑authorize**. This step is not optional: the OAuth refresh grant never
   re‑sends `scope`, so an existing sign‑in keeps its read‑only grant until you consent
   again.

**What you can do.** Tick patch rows in the **Patches** tab, then use the action bar. Ticking
a row selects both that row's **patch** and its **device** — which of the two an action acts on
is the single most important thing to know here, so read
[Apply all vs apply selected](#apply-all-vs-apply-selected) before using either.

The action bar is one row: the selection, the buttons grouped by **mechanism** (that is what
decides the blast radius), an **Options** button whose label says what the next dispatch will do
(*Options: Dry run*, or *Live* in amber), and **Run a script…**. Each button names its own reach
(*All OS* installs everything approved; *Selected OS* installs only what you ticked), states it in
full in its tooltip, and repeats it as the first line of the confirmation dialog. After you
confirm, the dialog closes as soon as sending starts and you stay where you are. The **Jobs** tab
shows how many devices are done, and turning **Patch actions** off in Settings stops the devices not
sent yet. A toast says when sending has ended, and another when the batch has finished:

| Action bar group | Action | Endpoint | Notes |
|---|---|---|---|
| **Scan** | OS / Software | `POST /device/{id}/patch/{os,software}/scan` | Read‑only on the device; no confirmation needed. |
| **Apply all approved** | OS / Software | `POST /device/{id}/patch/{os,software}/apply` | Installs **every approved patch** on the device, not just the ones you ticked. |
| **Apply selected** | OS / Software | `POST /device/{id}/script/run` (remediation script) | Installs only the patches ticked **on that device**. Needs a configured script ID. |
| **Restart** | Reboot… | `POST /device/{id}/reboot/{mode}` | Asks for the mode and a reason (recorded in NinjaOne's activity feed) first. `FORCED` needs a typed confirmation. |
| *(not grouped)* | Run script | `POST /device/{id}/script/run` | Any script in the tenant's automation library. |

Confirmation dialogs, the Jobs tab and the audit log name these more precisely — *Apply all OS
patches* vs *Apply selected OS patches*, and so on for software.

### Apply all vs apply selected

NinjaOne's API has **no per‑patch apply endpoint**. `/patch/{os,software}/apply` installs
everything approved on the device and cannot be told which patches to install — so ticking one
row and pressing **Apply all OS patches** installs that device's entire approved backlog.

Installing a specific subset is possible only by running a library script that takes a target
list. Because those are different mechanisms with different blast radii, they are separate
actions under separate headings in the action bar, and the toolkit warns when you pick the
untargeted one while holding a partial selection:

- **Apply all approved** — native endpoint, whole approved backlog, no preview, runs
  as NinjaOne's agent (the shared *Run as* / *Dry run* options do not reach it). The confirm
  dialog shows, per device, how many approved patches it will install and how many are still
  pending approval (from the patch data already loaded; "unknown" if none is).
- **Apply selected** — remediation script, only the ticked patches, and each
  device receives only *its own* ticked patches rather than the union of the selection.

A device with nothing ticked of that patch family is dropped from a targeted apply rather than
being sent an empty list.

### Setting up the remediation scripts

Reference scripts that implement this contract ship in [`remediation/`](./remediation/README.md):
`Install-SelectedWindowsUpdates.ps1` installs only the listed KBs through the Windows Update
Agent. `Install-SelectedSoftwarePatches.ps1` maps each listed title to a WinGet package through an
explicit table you extend, and upgrades it with Microsoft's `Microsoft.WinGet.Client` module.
Running it as SYSTEM needs PowerShell 7 on the device, and running it as a Windows credential
doesn't. That README covers how to import them, which Run as to use, the exact parameter format
and the exit codes.

NinjaOne has **no script‑upload API**, so add the scripts by hand under **Administration →
Library → Automation**, then paste each numeric ID (from the script's URL) into **Settings →
Patch actions**. Two IDs are configured separately, because the two patch families are targeted
differently:

| Setting | Script variables it must declare | How targets are passed |
|---|---|---|
| **OS remediation script ID** | `kbAllowList`, `rebootBehavior`, `dryRun` (String/Overridable) | `kbAllowList=5034123,5034567` — comma‑separated KB numbers |
| **Software remediation script ID** | `productAllowListB64`, `rebootBehavior`, `dryRun` | `productAllowListB64=<base64>` — titles joined by `\|`, then base64‑encoded |

Third‑party patches carry no KB number, which is why software targets are matched by **product
title** and base64‑encoded: NinjaOne splits the `parameters` string on spaces, and product
titles contain spaces. An OS remediation therefore skips third‑party patches and vice versa.

An unset script ID is a hard blocker on the corresponding action, not a silent no‑op. So is a
script that doesn't declare the variable its targets are sent in: one that ignores the list could
install everything it finds. The IDs are resolved from Settings in the backend — never taken from
the request.

**Targeting KBs from the generic Run script action** works too: the toolkit reads
`/automation/scripts` and offers per‑KB targeting only for scripts that declare a
`kbAllowList` variable.

**Guardrails**, all enforced in the Rust backend rather than the UI:

- Dry run is the default for scripts, and is allowed only for a script that declares a
  `dryRun` variable — one that ignores it would run for real. Hand‑typed parameters can't be
  dry‑run (they are sent verbatim), and the native endpoints have no preview mode, so a "dry
  run" of either is refused outright instead of pretending.
- Every mutating action needs a confirmation token bound to that exact device set and
  parameter string, single‑use and valid for five minutes.
- Blast‑radius cap (default 25 devices) and org‑span cap (default 1) are hard blockers.
- Offline devices are skipped by default — NinjaOne *queues* work for them, so an action
  sent now can restart a machine hours later.
- An optional maintenance window (days and hours in this computer's local time, set in
  Settings) gates every change. If Settings allows it, a per‑dispatch override in the action bar
  bypasses it for that one dispatch, and the audit trail records it.
- A dispatch whose POST times out is recorded as **Unknown** and never retried: it may
  already be running on the device.

There is no script‑output endpoint in the NinjaOne v2 API, so the Jobs tab reports the exit
code and links you to the activity/job ID to look the run up in the NinjaOne console.

## Security

- Access tokens are kept in memory; the refresh token and optional client secret live in
  the OS keyring (Keychain / Credential Manager / Secret Service; on Windows as local, not
  roaming, credentials). Nothing sensitive is written to `settings.json`. **Sign out** removes
  the saved sign-in of every instance and client id this install has used, not only the
  current one.
- The app requests read‑only (`monitoring`) scope unless **Patch actions** is enabled, which
  adds `management`. Turning the feature off returns it to read‑only at the next sign‑in.
- Every dispatched action is appended to `action-audit.jsonl` beside `settings.json`, with
  credential‑shaped script parameters redacted. Tokens are never written there. The
  **Jobs** tab renders it under *Audit trail*; unlike the per-session job list it survives a
  restart and **Clear finished** does not touch it.
- Besides NinjaOne, the app downloads public data from `api.msrc.microsoft.com` and
  `www.cisa.gov` for the exploit marks (Settings can switch this off). Those requests carry no
  credentials and nothing about your tenant; the copy is kept in `exploit-data/` in the app's
  local data directory (below).
- Bulky, machine-local state — `logs/` (rolling daily logs, seven days kept), the first-seen
  record, the run snapshots and `exploit-data/` — lives in the local data directory, not beside
  `settings.json`: on Windows that is Local rather than Roaming AppData, so none of it rides a
  roaming profile. An existing install moves these folders there on first launch.
  **Settings → Open diagnostics folder** reveals them — that is what to attach to a bug report,
  since a bundled app launched from Finder or the Start menu has nowhere for stdout to go.

## Updates

The app checks GitHub for a newer release on launch and, when there is one, shows **Update
available** in the top bar; clicking it shows the new version's release notes and offers to install
it. Toggle the launch check under **Settings → Automatically check for updates**, or click **Check
for updates** there anytime. Updates are signed (minisign) and verified
before they install, and only apply once a release is published — so a draft release never ships to
users.

## Contributing

Issues and PRs are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) and
[AGENTS.md](AGENTS.md) (the conventions every contributor follows). Run
`just verify` before opening a PR. Report security issues privately via the
[security advisory flow](https://github.com/tiredithumans/ninjaone-patch-toolkit/security/advisories/new),
not a public issue (see [SECURITY.md](.github/SECURITY.md)).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT License ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
