# Changelog

All notable changes to the NinjaOne Patch Toolkit are documented here. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

The release workflow publishes each version's section below as the GitHub release
notes and as the `notes` in the updater manifest, so the in-app **Update available**
window shows this text. When cutting a release, rename `[Unreleased]` to the new
version and start a fresh `[Unreleased]`.

## [Unreleased]

## [0.26.3] - 2027-01-01

### Changed

- Updated the libraries the app is built on to their latest releases.

## [0.26.2] - 2026-12-30

### Security

- On Linux, another program on the same computer can no longer cut the app off from the system keyring or make it use up memory.

## [0.26.1] - 2026-12-28

### Changed

- Updated the libraries the app is built on to their latest releases.

### Security

- On Linux, another program on the same computer can no longer stop the app from reading or saving your sign-in in the system keyring.

## [0.26.0] - 2026-12-22

Easier to use with the keyboard, at larger text sizes and when something fails.

### Added

- Ctrl or ⌘ with +, - and 0 makes the whole window larger, smaller or normal size again, and every screen stays usable at 200%.
- The Jobs tab shows how many jobs failed or timed out until you clear them, and a batch with failures is announced as an error.
- Device names in the Failures, Compliance, Changes, Jobs and by-patch lists open the device's details.
- "Go to the actions" appears after the row you last ticked when you use the keyboard.
- Definitions and "exploited" marks open with the keyboard or a tap, not only on hover.
- The single-key shortcuts can be switched off in the shortcuts window.
- The first-run screen links to the NinjaOne setup guide.

### Changed

- A failed job shows NinjaOne's reason in words, with the full message under Details and Retry beside it.
- Windows narrower than 1200 pixels hide the Organization column until you choose your own columns, so patch names stay readable.
- Failed queries, sign-ins and saves are explained next to the button that tries again, no longer in a message that covers the page.
- Fields, filters and buttons have clearer outlines, warnings and errors are easier to read in the light theme, and Windows High Contrast shows which tab and view are selected.
- Messages with a button stay on screen for 12 seconds.
- Updated the libraries the app is built on to their latest releases.

### Fixed

- Ticking the first row no longer moves the table.
- Starting a query with the keyboard no longer loses your place on the page.
- In the web demo, every figure on the Compliance tab now counts the same patches.

## [0.25.2] - 2026-12-21

Safer patch actions, fewer forced sign-ins, and a Patches table that works better in a small window.

### Added

- The action audit trail shows who a script ran as and the reason given for a reboot.

### Changed

- Queries limited to an organization, location or role, and queries on fleets with one very large site among hundreds of small ones, download long patch lists and install history more evenly, so large ones finish sooner.
- A slow device-health response no longer holds up a query: 15 seconds after the devices are in, the results appear without reboot reasons and vulnerability counts until a later retry.
- Job results are checked less often once a batch is more than 5 minutes old, so large batches make far fewer requests to NinjaOne.
- The confirmation closes once an action starts being sent, and the Jobs tab shows how many devices are done.
- In a small or narrow window the Patches table gets more room: the bars above it take less height, and the device and status stay in view while the other columns scroll.
- "Reboot pending" has its own symbol, no longer the one for "reboot required", and a key under the Patches table explains the symbols when the window is too narrow for the words.
- The list inside an open patch group names its columns.
- When no patches match, the Patches tab names the filters the query was run with.
- Updated the libraries the app is built on.

### Fixed

- Turning **Patch actions** off in Settings now stops a batch that is still being sent; the Jobs tab lists the devices not sent yet as skipped and says why.
- An action waiting out a NinjaOne rate limit is no longer sent after the maintenance window has closed, and a batch where nothing was sent says so instead of "Dispatched to 0 devices"; the Jobs tab shows each unsent device and why.
- An approval given before the computer went to sleep expires after five minutes, instead of still being good hours later.
- After the computer wakes, device status and patch data from before it slept are fetched again instead of being shown as current.
- Jobs no longer all turn to "Timed out" when the computer wakes up or the connection drops at the 45-minute mark; their results are picked up once NinjaOne can be reached.
- Installing only selected patches is blocked when the script does not declare the variable that carries the list (`kbAllowList` or `productAllowListB64`), and the message says which script and variable to fix.
- Quitting while a batch is being sent records for each device whether it was not sent, was still being sent, or was sent and awaiting its result.
- Renewing the sign-in no longer signs you out when you switch instance and back, when a query is cancelled or fails, or when two copies of the app run.
- A brief NinjaOne or keychain problem while the sign-in is being renewed no longer fails a query when the current sign-in is still valid.
- Sign-in stops at once with a clear message when the browser cannot be started, instead of waiting three minutes; on Windows it can still wait.
- **Sign out** shows its warning about jobs still running on the first click instead of closing the menu, and counts devices not sent yet.
- **Clear stored secret** no longer saves your other unsaved edits in Settings.
- A long download is no longer thrown away when NinjaOne rate-limits the app several times in a row; it carries on from the same page.
- When a patch group, the audit trail, the script library, or the organization, location, role or group lists can't be loaded, the app says so in its place and offers Retry, instead of showing an empty list.
- CVEs and exploited marks no longer go missing when the downloaded data can't be saved to disk; the app uses the download and says it wasn't saved.
- The exploit-data note says which Microsoft release months are missing, and mentions an older copy only for data that has one.
- A first-seen record that cannot be read is no longer overwritten: a locked one is used again once it can be read, and a damaged one is kept beside the new one.
- The HTML report's Changes table always shows resolved and newly failed patches, however many are newly pending, and says when a list is cut short and how many there are in all.
- Messages appear above an open dialog instead of behind it.
- The action bar no longer asks you to select rows when actions aren't available.

### Security

- The action audit log no longer records some script-parameter credentials in readable form, such as values starting with `-` or `/`, values after `Bearer` or `Basic`, and values in brackets.
- The software remediation script also checks the signatures of hidden files in the WinGet module before loading it; paste the new copy into your NinjaOne script library.

## [0.25.1] - 2026-12-18

### Changed

- If the app can't read this computer's time zone, the maintenance window for device actions stays closed and the message says why.
- Updated the libraries the app is built on, including the one that encrypts its connections.

## [0.25.0] - 2026-12-11

### Changed

- SLA status and patch age now count from NinjaOne's release date for a patch or from when it was first seen, whichever is earlier, so patches released before your fleet first reported them show as older.
- Updated the libraries the app is built on to their latest releases.
- The Reboot Expected column shows NinjaOne's own answer for a patch (Yes, Maybe or No) when it provides one, and falls back to the estimate from the patch name.

## [0.24.3] - 2026-12-08

### Security

- Connections to NinjaOne and the update server now offer post-quantum key exchange.
- Updated the JSON library the app is built on, picking up three upstream security fixes.

## [0.24.2] - 2026-12-04

### Changed

- Updated the libraries the app is built on, including Tauri 2.13.

## [0.24.1] - 2026-11-23

### Security

- Updated the libraries the app is built on, picking up two upstream security fixes.

## [0.24.0] - 2026-11-14

Faster queries on large fleets, a results area that shows what a running query is doing and lets
you cancel it, and more of the window for the Patches table.

### Security

- Two copies of the app running at once no longer let one silently undo the other's settings,
  such as turning device actions off.
- The app window can now only receive events from the app, not call its other built-in
  functions.

### Added

- A running query can be cancelled, and while the first one runs the results area shows each data
  feed's progress against its size.
- A failed query says what went wrong in plain words, keeps the technical message under Details,
  and has a Retry button.
- Failures, the Compliance tables, Needs Reboot and both Jobs tables sort by clicking a column
  header, and Shift-click ticks or clears a range of rows on Patches and Needs Reboot.
- The device details window links to the device's page in NinjaOne.
- Settings has section links that stay in view while you scroll.

### Changed

- Queries are faster on large fleets: the device list starts loading at sign-in, the first query
  no longer fetches its two largest feeds one after the other, Installed/Failed history downloads
  in parallel, results appear before the run's history is saved, and small fleets make fewer
  requests.
- A query limited to certain organizations, locations or roles downloads only their patches when
  the whole fleet isn't already loaded, and the live "job running" markers download only that
  scope's jobs.
- The Patches table shows about half again as many rows in the default window, with First seen and
  Installed visible again: the action bar is one line until you tick something, the view controls
  share the filter row, rows are at most two lines, dates show the day (hover for the time), the
  "Changes since…" notes open from an ⓘ, and the pager sits under the table.
- An available update shows as an "Update available" button in the top bar instead of a dialog at
  launch.
- Refreshing the same query keeps your selection, so you can send Software after OS without
  re-ticking.
- The action confirmation says how current each device's online/offline status is, and devices
  still queued when the maintenance window closes are no longer sent the action.
- "Patch data as of" also reflects when the device list was last fetched, so it never looks fresher
  than it is.
- Applying a preset ignores organizations, roles and groups this instance doesn't have, and says
  how many were dropped.
- Pending-patch age buckets agree with the SLA, and the HTML report's charts show the same
  organizations and operating systems as its tables.
- The audit trail names the NinjaOne instance when it holds dispatches from more than one.
- Installers include THIRD-PARTY-LICENSES.md.

### Fixed

- Two actions of the same type sent to one device seconds apart no longer report each other's
  result.
- A script run with typed parameters no longer lists ticked patches it never sent.
- Patch actions NinjaOne accepts with an empty response are no longer reported as "outcome
  unknown".
- Auto-refresh no longer runs while an action is being planned, and rows are no longer unticked
  under an open confirmation; anything a refresh removed is deselected once the dialog closes.
- Rows ticked while a refresh is being checked stay selected.
- Open groups in the grouped Patches view stay open through auto-refresh.
- The CVE search no longer shows an answer from earlier results, and the Trend tab picks up each
  new run.
- Patches with a status this app doesn't recognise appear under Pending, where they were already
  counted.
- Reports no longer fail when a NinjaOne response is cut off partway, and a large report recovers
  when NinjaOne rejects its paging cursor or sends an empty page early. A page that can never be
  read fails straight away instead of after two full re-downloads.
- Queries against an unreachable NinjaOne instance fail promptly instead of retrying one after
  another for minutes, and a failing device health feed no longer re-downloads the whole device
  list every minute.
- If the OS keychain is locked when the app starts, sign-in works once it is unlocked, without
  restarting, and a locked keychain can no longer cost you your saved sign-in.
- A CSV export saved while a refresh lands contains the results its file name describes.
- Saved files can no longer be left half-written by a crash or a second copy of the app.
- If part of an exploit-data download fails, the app retries it at the next launch instead of
  waiting up to 12 hours.
- On a multi-monitor Windows setup with different display scaling, the window no longer changes
  size each time the app starts.
- Organizations whose names differ only in capitalization list in the same order every run.
- After a dialog opened from a menu or the Reboot popover closes, keyboard focus returns to the
  button that opened it.

## [0.23.0] - 2026-11-10

A usability pass: screens stop saying things that are not true yet, filters can be reset, errors
stay readable, and Settings explains its connection fields.

### Added

- **Reset filters** in the scope bar puts every filter back to the starting query, including after a drill-down replaced your scope.
- Pressing Enter in Search or "OS name contains…" runs the query.
- "Data as of…" also shows how old the data is ("12 min ago").
- Settings shows the redirect URI to register in NinjaOne, with a Copy link, and a short hint under each connection field.
- Settings marks unsaved changes beside the Save button.

### Changed

- Confirming a live action that changes devices uses a red button, and a list of up to ten target devices is shown without expanding it.
- An unavailable action button can be reached with the keyboard and says why it is unavailable.
- "Run a script…" is disabled until patch rows are selected, and the action bar says when it is checking a plan.
- Buttons that cannot be pressed no longer light up on hover, and checkboxes, text boxes and focus outlines follow the app's colours.
- Sign-in errors are written in plain sentences that say what to do next.
- Sign out asks for a second click while jobs you dispatched are still running.
- An error notification no longer disappears when a success message arrives, and a notification stays up while the pointer is on it.
- The Export menu says what an export contains and shows when a save is in progress.

### Fixed

- Saving Settings with a new instance says that it signed you out.
- A failed clipboard copy is shown as an error.
- Screen readers announce a query once when it starts, not on every tick of its timer.
- Custom date ranges say they are UTC days, and a reversed First seen range is flagged beside the dates.
- Saving a preset under an existing name shows **Replace** instead of overwriting silently.
- A disabled Locations or Groups picker says why in its tooltip.
- The "Sign in" card and button no longer flash at launch when you are already signed in.
- Needs Reboot and Failures say "Run a query…" before the first run instead of reporting nothing found.
- A failed Trend or Needs Reboot load shows the error with a way to retry, not an empty view.
- A page or sort that fails to load no longer reads "Last query failed", and rows dim while the next page loads.
- An expired sign-in says so in plain words, and the top bar stops showing "Connected".
- Run query is disabled until you sign in, and Sign in appears only once a Client ID is saved.
- A banner with Retry appears when saved settings cannot be read at launch.

## [0.22.1] - 2026-11-10

Safer patch actions: the confirmation names exactly what will run, the audit trail records what
NinjaOne accepted, and sign-out and instance switches leave nothing of the previous session behind.

### Security

- The reference software remediation script starts PowerShell 7 only from Program Files and only
  when Microsoft signed it, calls `shutdown.exe` by full path in both scripts, and loads the
  WinGet module only when Microsoft signed it. Re-import both scripts from `remediation/` into
  the NinjaOne library to pick this up.
- An action's confirmation now names the script it runs and the identity it runs as, and refuses
  a script id that is not in your NinjaOne library or is deactivated there.
- The Run-as choice no longer carries over when you sign out or switch instances.
- Confirming an action no longer runs it on devices that changed since you reviewed it — for
  example an offline device that came back online. Review the plan again instead.
- **Sign out** now removes the saved sign-in of every instance and client id this install has
  used, not only the current one.
- The NinjaOne instance must be just an address such as `https://us2.ninjarmm.com`, with no user
  name, path, `?` or `#`.
- On Windows, the saved sign-in and client secret are kept as local credentials that no longer
  roam with your profile.
- Exported files are private to you from the moment they are created, and a failed or interrupted
  export leaves no partial file behind and no longer destroys the file it was replacing.
- The Trend tab shows only the signed-in tenant's runs.
- The audit trail hides more credential shapes in script parameters, such as JSON passwords.

### Changed

- Large fleets refresh faster and use less memory: results sort and compare with the previous run
  in about half the time, an unchanged run is not saved again, and each refresh sends the screen
  a fraction of the data it did.
- The Needs Reboot tab loads its pages as you move through them, and the Failures tab names up to
  100 devices per patch and says how many more there are.
- Large patch lists from NinjaOne are less likely to fail part-way through a slow download.
- Logs, the first-seen record, run snapshots and exploit data move to the app's local data
  folder, which on Windows no longer roams with your profile.
- The organization limit for one action counts organizations, so two with the same name count as
  two.
- Scans are limited to 500 devices at a time.
- Software titles containing `|` can't be sent to the remediation script.
- The audit log starts a new file every 8 MB instead of growing one file forever, and keeps
  every record.

### Fixed

- A failed or cancelled sign-in, sign-out or re-authorization no longer leaves the previous
  session's results on screen.
- Switching to another instance no longer leaves the previous instance's results on screen when
  saving the client secret fails.
- An action's confirmation no longer reopens after you sign out or switch instances.
- Pressing Escape after visiting the Patches tab no longer causes errors in the app.
- An export no longer fails because the exploit data's status is unusually long.
- A damaged line in the run history or audit trail no longer hides the rest of it.
- An action NinjaOne rejects for every device is no longer announced as dispatched; the message
  says how many devices were rejected.
- An update whose download stalls now fails after a while instead of leaving the app stuck on
  "Updating…".
- A crash is now written to the log file.
- An export no longer fails when a very long cell contains an emoji.
- An action no longer times out because this computer's clock runs ahead of NinjaOne's.
- The action bar now follows your saved settings, not edits left unsaved in the Settings dialog.
- In an action's confirmation, the lists of targeted and skipped devices can be opened from the
  keyboard.
- With auto-refresh on, the Trend tab no longer fills with identical runs: a run that changed
  nothing is recorded at most once an hour.
- Clicking **Re-authorize** twice no longer makes the sign-in you then complete fail.
- The action audit trail now records whether NinjaOne accepted each request, and closes the
  entries of actions still running when you quit the app.

## [0.22.0] - 2026-10-27

Exploit-aware patching: see which Windows updates close vulnerabilities attackers are using now,
and which devices are still exposed to a given CVE.

### Added

- Windows updates show how many CVEs they fix and are marked **exploited** when Microsoft or
  CISA reports one being exploited in the wild. The data downloads in the background from
  Microsoft and CISA (about 250 MB the first time) and can be switched off in Settings.
- **Known exploited only** on the Patches and Failures tabs lists just those updates, and the
  Excel and CSV exports add **CVEs** and **Exploited CVEs** columns.
- **Find CVE** on the Patches tab shows which devices are still missing the Windows update that
  fixes a CVE, with CISA's due date when it is known to be exploited.
- Device details and the Devices sheet show NinjaOne Vulnerability Management's critical, high,
  medium and low counts when your tenant imports scanner data.
- The reference software remediation script now patches 64-bit Git, Visual Studio Code and
  Notepad++. Re-import `remediation/Install-SelectedSoftwarePatches.ps1` into the NinjaOne
  library to pick it up.

### Changed

- By patch and By product list updates that fix an exploited vulnerability first, then the most
  severe, then the ones missing on the most devices.

## [0.21.1] - 2026-10-26

### Fixed

- Large patch queries are far less likely to fail when NinjaOne is slow to answer a page of the
  third-party patch feed.

### Changed

- Queries that download the third-party patch feed fetch it in parallel parts, so they finish
  faster on large fleets.

## [0.21.0] - 2026-10-23

Fewer and safer NinjaOne requests: lost patch-feed pages are re-read instead of skipped, rate
limits pause the whole app, and a tenant switch can no longer leak into in-flight requests.

### Added

- The software remediation script can update Microsoft Edge, and its log says how to fix error
  0x800706BA under a Windows credential. Re-import `remediation/Install-SelectedSoftwarePatches.ps1`
  into the NinjaOne library to pick it up.

### Changed

- A query can scope to at most 50 device groups.
- Live job status is checked every 30 seconds, less often while NinjaOne reports nothing running.
- Each try to reach a NinjaOne host that isn't answering gives up after 15 seconds instead of 45.

### Fixed

- A patch feed whose page was lost to a timeout or gateway error is re-read from the start instead
  of silently skipping rows.
- When NinjaOne asks the app to slow down, every request waits, not just the one that was told.
- Switching tenant or signing out no longer shows the previous tenant's organizations, locations,
  roles or scripts in the pickers, and a request still retrying across the switch is abandoned.
- A query scoped to device groups returns sooner, and names a group that no longer exists.
- An Installed or Failed query reports a failed fleet fetch right away instead of after the
  install history finishes downloading.
- Device groups, location names and reboot reasons that fail to load are retried after a minute
  instead of staying blank for up to fifteen.
- Job status checks slow down while NinjaOne is returning errors instead of retrying every 15
  seconds.
- Drilling into an organization no longer keeps a location from another organization in the query.
- If a dispatch's confirmation can't be read, the dialog now closes and points to Jobs instead of
  offering to send it again.

## [0.20.0] - 2026-10-23

Clearer reboot information, a device group filter, and live job status from NinjaOne.

### Added

- Patch rows mark patches whose install usually needs a restart (Linux kernel and core libraries,
  Windows cumulative updates, macOS updates) as "reboot likely", and exports add a Reboot Expected
  column.
- The Needs Reboot list, the Devices sheet and device details show NinjaOne's reason for a
  pending reboot.
- Filter by NinjaOne device group.
- See the patching, script and reboot jobs NinjaOne is running right now: a "job running" mark on
  devices, a list in device details, and a Running in NinjaOne section on the Jobs tab, refreshed
  every 30 seconds.

### Fixed

- The export's Needs Reboot column is now Device Reboot Pending: it reports whether the device is
  waiting on a reboot, not whether that patch needs one.

## [0.19.1] - 2026-10-22

### Fixed

- Queries no longer fail with "Invalid cursor." or come back short when NinjaOne returns an empty
  page partway through a patch list; the list is fetched again from the start.
- Counts of one read as one ("1 organization", "1 device").

## [0.19.0] - 2026-10-22

A redesigned layout: results fill the window, with filters, actions and settings in compact bars
and menus.

### Added

- First-launch guidance for connecting to NinjaOne and signing in.
- One-click "Include failed installs" and "Include installed" when those views are empty.

### Changed

- Results fill the window; Run query, Refresh and auto-refresh sit in one top bar.
- Filters fit in one row, and Status, Severity and Search appear only on the tabs they affect.
- A "Filters changed" badge shows when the results no longer match your filters; auto-refresh
  keeps the results you're viewing.
- Exports, theme and view links moved into menus; Settings opens as a dialog.
- More rows fit on screen; Location and Role are hidden by default (restore them from Columns).
- Tabs show counts, and the app reopens on the last tab you used.
- The action bar stays one row; run options are under Options, which shows whether the next
  action is a dry run.
- Sending an action keeps you on the current tab and tells you when it finishes.
- Compliance is one page, with section links and inline percentage bars.

### Fixed

- The device details dialog opens at full width again.
- The Jobs tab explains why a job can't be retried.
- Reboots from Needs Reboot no longer mention Dry run.
- The maintenance-window message no longer suggests overriding a retry.

## [0.18.0] - 2026-10-21

### Added

- **"Run as" is now a menu, in the action bar and in Settings.** The action bar lists the Settings
  default, the roles NinjaOne reports for the first selected device (System, Logged-on user,
  Preferred Windows local or domain admin), and that device's stored credentials by name. Picking
  a credential runs the script as that account. NinjaOne's Windows 3rd Party Patching preferred
  credential can't be chosen as a role for scripts, but you can pick the same credential by name.
  Settings offers the Windows roles as the default.

### Changed

- **The software remediation script (`remediation/Install-SelectedSoftwarePatches.ps1`) now
  installs updates.** It maps each selected NinjaOne title to a WinGet package through a table in
  the script, then upgrades it with Microsoft's `Microsoft.WinGet.Client` PowerShell module. It
  no longer calls `winget.exe`, whose output as SYSTEM can't be read reliably (the cause of
  "winget did not return a recognizable English package table"). Run as System, it uses
  PowerShell 7 when the device has it. Run as a Windows credential, it works in Windows
  PowerShell 5.1. If the module is missing, the first run installs it from the PowerShell
  Gallery. Copy the new script into your NinjaOne library, then add the products you patch to its
  table. A dry run lists any titles still missing. See `remediation/README.md`.

### Fixed

- **Dry runs of library scripts no longer fail with "Couldn't confirm that the script declares
  a dryRun variable (the script library: deserialize response body)".** If any script in the
  library had an empty (`null`) parameter, variable or operating-system list, the whole
  library failed to load. That blocked every dry run and stopped the script picker from loading. Those
  lists now load as empty. If the library still can't be read, the message now gives the
  underlying reason.

## [0.17.2] - 2026-10-20

### Fixed

- **Patch apply, scan and reboot jobs no longer end "Timed out" after 45 minutes when NinjaOne
  finished them.** NinjaOne reports these as separate start and end activities with their own
  status codes, which the Jobs tab didn't recognise. Jobs now settle when the run ends and show
  that activity's ID. A single patch failing to install no longer counts as the end of the run.

### Security

- **Updated certificate verification (`rustls-webpki` 0.103.16, `webpki-root-certs` 1.0.10)**
  for RUSTSEC-2026-0382 and -0383: distrusted intermediate certificates, including emSign's,
  could be accepted.

### Removed

- **The Jobs tab's Refresh button.** The list already updates live as jobs change, so the
  button re-read the same rows and appeared to do nothing.

## [0.17.1] - 2026-10-20

### Fixed

- **"Restart afterwards" now works for the software remediation script.** A missing space in
  its `shutdown.exe` call (`/d p:4:1/c`) made Windows reject the restart, so `rebootBehavior=Auto`
  never restarted anything. Re-import `remediation/Install-SelectedSoftwarePatches.ps1` into the
  NinjaOne library to pick it up.
- An "Apply selected" request that names a device with no selected patches of its own is now
  refused before anything is sent, instead of running the script there with an empty list.
- **"Include offline devices" is disabled while Settings → Patch actions doesn't allow offline
  targets.** It used to be offered and then ignored. An offline device's skip reason now says
  which switch is off.
- The Jobs tab's **Mode** no longer reads "Live + reboot" for every install. It now says
  "Live + restart if pending" only when the script was told to restart, and "Live (may reboot)"
  for the install-all actions, where NinjaOne's own policy decides.

### Changed

- **The confirm dialog lists what each device will be told to install**, as KB numbers or product
  titles, above the exact parameter string (which for software patches is unreadable base64). Its
  first lines also say whether this is a dry run or a live run. If Dry run is ticked but the action
  doesn't support it, the dialog says it will run for real.
- The confirm dialog warns when a selected patch is **REJECTED in NinjaOne**: "Apply selected"
  installs it anyway.
- The action bar notes ticked OS patches that have no KB number (such as macOS updates), which
  "Selected OS" can't send.
- Each Jobs row shows the patches that device was sent. For "Apply selected" jobs, the exit code
  comes with its meaning, e.g. "4 · restart held back", with the full explanation on hover.
- Clearer wording: the Dry run checkbox and the post-dispatch message say a dry run's report is in
  NinjaOne's activity for the run. The restart checkbox now reads **Restart afterwards if a restart
  is pending**, because the OS script also restarts for a restart that was already pending. The
  docs describe exit code 4 the same way.

## [0.17.0] - 2026-10-20

### Fixed

- **"Apply selected OS/software patches" dispatches again.** Every selected-patch dispatch
  failed before it left the app with *encode plan_action: Map key is not a string and cannot be
  an object key* — the per-device target list was keyed by device id as a number, which the IPC
  serializer refuses. The keys are now sent as strings.
- **A patch feed can no longer end early on an empty page.** NinjaOne's cursor announces the
  scan's total, and in the field the OS feed answered the second page of a 6,721-row scan with
  no rows at all; the fetch took that as the end and every rollup ran on 5,000 of them. An empty
  page short of the announced total is now re-read, and one that stays empty fails the query
  instead of returning a partial fleet as complete.
- The log now records, for each paged NinjaOne fetch, how long it took and what the server's
  cursor said about the scan when it opened (`count`, `expires`, the first page's actual size),
  plus how long each query spent fetching, assembling, comparing with the previous run and
  saving — so a slow or failing query on a very large feed can be diagnosed from the
  diagnostics folder.

### Security

- Excel export now uses zip 9, clearing RUSTSEC-2026-0367, -0368 and -0369. The auto-updater
  still bundles zip 4 until Tauri ships a fix; it only unpacks updates whose signature has
  already been verified.

## [0.16.0] - 2026-10-14

### Changed

- **The headline compliance figure is now "Within SLA".** A device is Within SLA when none of
  its pending patches has been pending longer than its severity's SLA window. The old figure —
  no pending patch of any severity or age — is still shown beside it as **Fully patched**. Both
  appear in the Compliance and By OS tables, the workbook's Compliance sheets and the report; the
  bar charts now plot Within SLA. The Devices sheet and the device drill-down say whether each
  device is Within SLA and how many of its patches are past SLA.
- **The organization table ends with an "All organizations" row**: the fleet's figures,
  weighted by device rather than averaged across organizations.
- **Organizations with no online, patchable device are named under the table** instead of
  silently missing from it.
- **The Trend tab charts Within SLA and Fully patched, and "Pending patches" is now the real
  pending count** (it used to chart the number of rows the query returned, after every filter).
  Runs recorded before this release were calculated differently, so they are left out of the
  trend and the tab says how many; the trend restarts from your first run on this version.
- **Percentages show one decimal everywhere** (87.5%, never rounded up to 100%), so the Compliance
  tab, the Trend tab, the workbook and the report agree.
- **A third-party update is tracked per product, not per version.** When a newer version of, say,
  Chrome replaces the pending one, "Changes since last run" no longer reports one resolved and one
  new patch, and the patch keeps its age. The first run after upgrading reports no previous run
  to compare with.
- **Security patches now count as urgent.** The compliance tables' backlog columns are renamed
  **Urgent Pending** and **Urgent Past SLA** (formerly "Pending Critical/Important" and "Aged
  (past SLA)") and now count Critical, Important *and* Security patches. NinjaOne grades most
  monthly OS security updates `security`, not Critical or Important, so these columns used to leave
  most of them out. Expect both numbers to rise; the Devices sheet, the device drill-down and the
  Trend tab use the new names.

### Added

- **Every compliance figure now says what it means.** The Compliance tab opens with four headline
  figures — Within SLA, Fully patched, Urgent pending and Excluded devices — each with its "n of
  N" and a one-line definition. A **How these numbers are calculated** panel defines every term
  from the result's own SLA policy, and every column header shows its definition when you hover
  it (dotted underline). The bar charts have a colour key, and the summary line says how many
  devices the figures count. The report and the workbook's About sheet carry the same headline
  figures and definitions.
- **The offline-devices list shows each device's Last Contact** beside the age of its patch
  data, in the app, the report and the workbook.

- **The app keeps its own record of when each pending patch was first seen.** NinjaOne's only
  date on a patch record is when it last collected the data, which may refresh on every scan — if
  it does, every patch looks a day old and nothing ever shows as past SLA. Ages are now measured
  from the earlier of NinjaOne's date and the first time this app saw the patch pending. The record
  starts with your first query on this version, so ages build up from then: if NinjaOne's dates do
  refresh, expect Within SLA to fall about one SLA window (30 days by default) after upgrading as
  real backlog starts to count. The Compliance tab says how many pending patches the app's record
  dated, which shows which kind of date NinjaOne is sending.

- **A "No SLA" switch for each severity in Settings → Patch SLA.** A severity switched to No SLA
  never counts as past SLA; its patches still count as pending. **Optional is switched on by
  default, including on existing installs**, so an optional backlog nobody intends to install
  (driver and feature packs) stops counting against the SLA. Untick it to restore the old
  behavior. Unrated (Unknown) patches always keep the default window. The SLA policy line on the
  Compliance tab, the report and the workbook names the bands with no SLA.

### Security

- **Updated the TLS library (`rustls` 0.23.46)** for RUSTSEC-2026-0346 to 0349: TLS secrets in
  debug output, a downgrade of later connections' key exchange, unbounded certificate
  decompression, and data sent to the wrong server after an ECH rejection.

## [0.15.4] - 2026-10-10

### Fixed

- **Signing out or switching tenant no longer repaints the ended session's rows.** A query that
  finished just as the session ended could still report back afterwards and fill the table from
  a cache the backend had already dropped, so Next page came back blank under "Rows 101–200 of
  N". That reply is now discarded.
- **The maintenance-window override is cleared when the session ends.** A sign-out, a tenant
  switch, or a dispatch cut short by either left the box ticked, so the next session's first
  dispatch would carry the override unless the operator unticked it. It is now cleared with the
  rest of the session.
- **The group pager no longer shows the previous grouping's total.** Changing the grouping (or
  applying a view link that changes it) left the old count on the pager while the new group
  headers loaded, and kept it there if they failed to load. It now starts from zero.
- **Select-all now reads fully checked on a page or group that lists a patch with no device.**
  Such a row can never be ticked, but the header counted it, so the box stayed partly checked
  however many rows were selected. It is no longer counted.
- **A header checkbox no longer shows ticked when the click selected nothing.** The browser
  flips the box before the app runs, and when the toggle changed nothing — a group whose members
  failed to load, a page with nothing selectable — the box kept the browser's state. It is now
  written back from the selection after every click.
- **A group whose members failed to load can be opened or ticked again to retry.** The failed
  load was cached as an empty group, so the header checkbox did nothing and re-opening never
  tried again until the next query. Both now reload the members.
- **The "Dispatching N/M…" counter no longer flickers while an earlier batch is still being
  polled.** Each 15-second poll tick reset the counter mid-dispatch, so the label fell back to a
  bare "Dispatching…" until the next device completed. It now moves only when a device's
  dispatch completes.
- **A finished job can no longer be shown as still running by a late dispatch response.** The
  response carries the batch as it was when the requests returned; if the poller had already
  settled a job before that arrived, the row went back to its earlier state and, since the
  poller never re-sends a finished job, stayed there until Refresh. A finished row now keeps its
  result.
- **Auto-refresh no longer collapses the groups you have open.** In a grouped Patches view every
  automatic refresh closed the expanded groups and forgot their members. The groups still on the
  page after the refresh now reopen with fresh members; a manual Run or Refresh still starts
  collapsed.
- **A quick Run pushes the next automatic refresh a full cadence out.** The countdown restarted
  only if the once-a-second ticker happened to see the run in flight, so a run served from the
  cache in under a second left it where it was and an automatic refresh could land seconds later.
  It now restarts whenever a run lands.

### Changed

- **The Jobs tab's audit panel says what it shows.** It read "Every dispatch this install has
  ever made" but shows only the newest 500 records; the copy now says so and names
  `action-audit.jsonl` as the full log.

## [0.15.3] - 2026-10-09

### Fixed

- **A sign-in whose token could not be saved no longer leaves the previous operator's.** When
  the OS keyring refused to store a new sign-in's refresh token, the earlier session's token
  stayed on disk, so the next launch restored it and signed the earlier operator back in. The
  stale entry is now removed; the new session stays signed in and a restart asks you to sign in
  again.
- **A keyring fault during a token refresh no longer stalls every waiting request.** When the
  saved sign-in could not be read (a locked keychain, no Secret Service), every request a query
  had queued behind the refresh repeated the read in turn. The waiting requests now report the
  same error, and the next query tries again.
- **A device whose dispatch failed inside the app no longer vanishes from the Jobs tab.** If the
  task sending one device's request crashed, that device had no job row and nothing to poll,
  while its request may already have reached NinjaOne. It now shows as **Unknown** and the
  poller resolves it from the activity feed like any other ambiguous send.

### Changed

- **Jobs and audit records name a script by its library id as well as its name.** A script job's
  detail (and its audit line) carried only the name the window sent along, which nothing checks
  against the script the plan resolved and the device ran. It now reads `Name (#42)`, and an
  "Apply selected" remediation records the id of the script configured in Settings
  (`Apply selected OS patches (#7)`), so the trail names what ran.
- **Dispatching a batch opens the audit log once, and job polling sends only what changed.** The
  opening audit record for every device in a batch is written in one pass before any request
  goes out, instead of one write per device; and each 15-second poll now passes the Jobs tab only
  the rows that changed, instead of every pending row.
- **A refresh of the same query no longer re-reads the previous run from disk.** The "changes
  since the previous run" diff loaded and parsed that run's snapshot file on every query, even
  an auto-refresh tick over the same scope; the snapshot this app wrote last is now kept in
  memory for the next run of that scope.
- **Auto-refresh re-checks a large selection in one request.** After a silent refresh the app
  asked the backend for each selected device's rows one call at a time, in series, to drop ticked
  patches that are no longer listed; it now asks for all of them at once.
- **Select-all and group checkboxes update the selection once.** Ticking a page or a group's
  members applied the change one row at a time, so the action bar, the header checkbox and every
  row checkbox re-ran once per row; a 500-row group tick now runs them once.

## [0.15.2] - 2026-10-05

### Fixed

- **Patch actions no longer lock mid-session after a token refresh.** A refresh response may
  leave out the granted scope when it has not changed; with an opaque access token the app read
  that as "can't tell" and blocked every write until the next sign-in. A refresh now keeps the
  scope the session was already granted.
- **Signing in no longer reuses the previous operator's saved sign-in.** When a sign-in that
  issued no refresh token followed an earlier session on the same instance, the app kept the
  earlier session's refresh token, in memory and in the OS keyring, so a later refresh or the
  next launch signed in as the earlier operator. A new sign-in now drops it.
- **A failed token refresh no longer retries once per waiting request.** When NinjaOne's token
  endpoint was rate-limiting or down, every request a query had queued behind the refresh tried
  it again in turn, piling onto the rate limit and stretching the wait. Requests that were waiting
  on a failed refresh now report its error, and the next query tries again.
- **A plaintext instance URL is upgraded to https however it is spelled.** A hand-edited
  `settings.json` holding `HTTP://`, `Http://`, `http:host` or `http:/host` was logged as
  "upgrading to https" but kept in cleartext, so sign-in, token refreshes and API calls sent the
  bearer token and client secret unencrypted. The URL is now rewritten from its parsed form,
  which also normalises it: an uppercase host becomes lowercase and a `:443` port is dropped. If
  your hand-edited instance URL was written that way, the app may ask you to sign in once more.
- **HTTP redirects are no longer followed.** A 307 or 308 from the token endpoint re-sent the
  refresh token, client secret or PKCE verifier to the redirect target, and a redirected patch
  action was sent again to a host the app never chose. A redirect now fails the request, and
  the error names the address NinjaOne redirected to (scheme and host only) so you can set
  **Instance** in Settings to it.
- **A patch feed whose paging cursor loops now fails instead of running forever.** A server
  that alternated between two cursors kept the query fetching the same pages until the app ran
  out of memory. A cursor seen earlier in the same fetch is now an error, and a fetch stops with
  an error after 10,000 pages.
- **The action audit log redacts more credential shapes.** Script
  parameters named `-Pwd`, `-Cred`/`-Credential`, `-Auth`, `-Sas` or `-Authorization`, a password
  inside a connection string (`Server=a;Password=…`, including MSBuild's `/p:Password=…`), the
  password in a URL (`https://user:…@host`) and a SAS `sig=` in a query string are now redacted,
  through the closing quote when the value is quoted. Ordinary flags such as `-PassThru`,
  `-KeyPath` and `-RegistryKey` keep their values in the log instead of showing `<redacted>`.
- **A patch-action plan prepared before a sign-out can no longer be confirmed after it.** If you
  signed out and back in, or switched instance, while the confirmation dialog was still being
  prepared, the plan's approval was issued to the new session, and confirming it could dispatch
  under a sign-in that never reviewed it. Planning now fails with "Plan the action again".
- **Signing out during a patch action stops the devices still waiting to be sent.** A batch
  larger than the concurrency setting kept sending to its queued devices after you signed out,
  signed in again or switched instance, and its jobs then appeared in the new session's Jobs tab.
  Devices still queued are now recorded as not sent, a notification says how many had already
  been sent (the confirmation closes rather than offering to re-plan and send again), and none
  of its jobs carry over to the new session. This includes a request waiting to retry after
  NinjaOne rate-limited it, which used to retry under the next sign-in.
- **Job status checks that span a sign-out no longer leak into the next session.** A status
  check still running when you signed out, signed in again or switched instance sent the
  previous session's jobs to the new session's Jobs tab, cleared the new instance's cached patch
  data, and wrote the closing audit record under the new instance's name. Its results are now
  kept out of the new session, and the audit record names the instance the action was sent to.
  A job whose outcome was still unknown when the session ended is closed in the audit log as
  unresolved instead of being left open.
- **Clearing the Jobs list no longer stops tracking jobs that are still running.** **Clear
  history** emptied the whole list, so a job still in progress was never checked again: its
  outcome never appeared and the audit log never recorded one. The button is now **Clear
  finished**, and it removes only jobs that have finished.
- **Devices late in a large patch action no longer time out early or pick up an older result.**
  A job's dispatch time was taken when the batch started rather than when its device was sent,
  so in a batch larger than the concurrency setting the devices waiting their turn lost that wait
  from their 45-minute timeout, and their job could be matched to an activity from before the
  action was sent. The dispatch time shown in the Jobs tab is now when the request went out.
- **Job status checks for a large patch action no longer flood NinjaOne.** Every 15 seconds the
  app checked every device still in progress at the same moment, so a batch of hundreds of
  devices could hit NinjaOne's rate limit, and each round of checks then waited out the limit
  and took far longer. At most 8 checks now run at once.
- **"Changes since the previous run" no longer skips a run.** A query that started right after
  another one finished, such as an auto-refresh tick or a quick re-run, could compare against
  the run before that one, and list as new or resolved patches that had already been reported.
  A query now finishes saving its comparison point before it returns.

### Changed

- **Selecting rows, opening patch groups and job status updates do less work.** The select-all
  and group checkboxes no longer copy up to 500 rows on every selection change, an open group
  is no longer re-rendered when another group loads, and a job status update re-renders only
  the Jobs rows it changed.
- **Excel export uses less memory on large fleets.** The Patches sheets now stream their rows to
  a temporary file as they are written instead of holding the whole table in memory until the
  workbook is saved. The workbook's contents are unchanged.

## [0.15.1] - 2026-09-30

### Fixed

- **Windows: Run query no longer closes the app.** The 0.15.0 release build overflowed the
  main thread's 1 MiB stack (`0xc00000fd`) when a query finished. The Windows build now links an
  8 MiB main-thread stack.

### Changed

- Dependency updates: `tauri` 2.12, `leptos` 0.8.21 and other minor/patch bumps.

## [0.15.0] - 2026-09-27

### Added

**Patch actions**

- **Maintenance-window editor.** Settings → Patch actions now sets the window's days and open/close
  times (this computer's local time; a window may wrap past midnight). When Settings allows
  overrides, the action bar offers "Override the maintenance window for this dispatch". The
  override applies to one dispatch only and the audit trail records it as "Live (window
  override)". The outside-the-window blocker shows the window and the exact steps to override it.
- **"Apply all" shows what it will install.** The confirm dialog lists, per device, how many
  approved patches NinjaOne will install and how many still await approval, warns when a device
  has nothing approved, and says "unknown" when patch data isn't loaded.
- **Reboot or scan from the Needs Reboot tab.** Tick devices (or a page) and use the same action
  bar as the Patches tab. Only Reboot and the scans are offered there.
- **Retry failed jobs.** A failed job in the Jobs tab has a Retry button, and a batch with several
  failures has "Retry N failed". A retry reopens the normal confirmation with the options the job
  was sent. A job with an unknown outcome is never offered a retry: it may already have run.
- **Reference remediation scripts** in `remediation/` for "Install only the selected patches".
  `Install-SelectedWindowsUpdates.ps1` installs only the ticked KBs through Windows Update and
  honours `dryRun` and `rebootBehavior`. `Install-SelectedSoftwarePatches.ps1` validates the
  selected product list but installs nothing until you add an install mechanism; until then it
  exits 10, so a run is never reported as a false success. `remediation/README.md` covers importing
  them into NinjaOne, the script variables to declare, the parameter format and the exit codes.

**Reporting**

- **Per-severity SLA targets** in Settings (blank uses the default SLA). Each pending patch is aged
  against its own severity's window.
- **Changes since the last run.** The Patches tab opens with newly pending, resolved and newly
  failed patches since the previous run with the same instance and filters; the workbook gets a
  Changes sheet and the HTML report a matching section.
- **Approval split.** Compliance now separates "Awaiting Approval" from "Approved, Not Installed"
  (per organization and per OS), and a **Stuck approvals** list shows devices whose approved
  patches are still not installed more than the default SLA window after NinjaOne first reported
  them — usually a sign the agent isn't applying patches.
- **Worst devices** (top 25 online devices by patches past SLA, then severity) and **offline
  devices with a pending backlog**, on the Compliance tab, in the workbook and in the HTML report.
- **First seen → installed** median and 90th percentile by organization and severity, from
  Installed records. It is indicative only: NinjaOne's `timestamp` is when the record was
  collected, not when the patch was released.
- **Review a past patch cycle.** The install-history window offers a Custom range (From/To) that
  replaces "last N days". It is saved in presets and view links and printed as absolute UTC bounds
  in both exports.
- **Group by product.** The Patches tab can fold every version of a third-party product (for
  example all Google Chrome builds) into one group.
- **Device drill-down.** Click a device name on the Patches or Needs Reboot tab to see its details,
  pending patches by severity, SLA backlog, failed installs and its patch rows.
- **Excel export:** dates are real Excel date-times (UTC, stated on the About sheet); a **Devices**
  sheet lists every in-scope device with its per-severity backlog; the About sheet and the HTML
  report state the NinjaOne instance, the app version and the SLA policy the numbers used.
- **Export CSV** of the Patches rows, with protection against spreadsheet formula injection.
- **Trend deltas per organization.** The Trend tab ranks organizations by regression since the
  previous comparable run.

**Operator experience**

- Auto-refresh shows a countdown with Pause/Resume, and waits while a dialog or Settings is open.
- Keyboard shortcuts: `r` run query, `1`–`6` tabs, `/` search, `[`/`]` page, `p` pause
  auto-refresh, `?` help. None of them dispatches, exports or signs out.
- A Columns menu hides and shows Patches-table columns (exports keep every column).
- "Copy view link" / "Open view…" share filters, tab, grouping and sort; a link from another
  instance warns before applying. The web demo keeps the view in its URL.
- Light / Dark / System theme (System is the new default), and the OS "reduce motion" setting is
  honoured.
- The desktop window reopens at its last size, position and maximized state.

### Changed

- **Dry run is refused unless the script declares a `dryRun` variable**, because a script that
  ignores it would run for real. Typed script parameters can't be dry-run.
- Trend cards show the change since the previous comparable run; the whole-series change moves to
  the card footer.
- Dispatched jobs are resolved with one activity-feed request per device per poll instead of one
  per job.
- The export's install-history line now states its window, e.g. "(last 30 days)".

## [0.14.4] - 2026-09-26

### Install this version manually

**The update-signing key was replaced, so this version will not arrive through the in-app
updater.** Copies on 0.14.2 or earlier only trust the old key, so they will not see this release.
Download and install 0.14.4 from the GitHub release page once. After that, updates arrive
through the app as before.

v0.14.3 was tagged but never released: its bundles could not be signed. Its notes ship here.

### Fixed

**Patch actions**

- **A dispatch with an uncertain outcome is shown as Unknown, not Failed.** A server error, a
  connection lost mid-request, or an unreadable response meant the action may already be queued,
  but the job read as Failed and looked safe to send again. It is now Unknown and is tracked to a
  result, never re-sent automatically.
- **Each dispatched action appears once on the Jobs tab**, not twice with one copy frozen.
- **"Install only the selected patches" sends each device its own target list.** The per-device
  list could arrive empty.
- **The confirmation covers the default "Run as" account.** Changing it in Settings after review
  now requires reviewing the action again.
- **A device listed twice in one request is refused** instead of receiving the action twice.
- **OS patch targets must be KB numbers.** Anything else blocks the dispatch instead of being
  written into the script's parameters.
- **A job is matched only to activity types its action produces**, so NinjaOne policy runs and
  unrelated system events can no longer close it.
- **The audit log records dispatches that failed immediately**, and hides passwords written as
  `-Password:value` or in quotes.
- **A failed dispatch keeps the confirmation open** with the error and a Re-plan button, instead of
  a dialog whose single-use token could no longer succeed.
- **"Update & restart" waits until in-flight jobs finish.**
- Patch rows with no device id can no longer be selected as action targets.
- **Changing the reboot reason after review now requires reviewing again.** The reason is sent to
  NinjaOne but was not covered by the confirmation.
- Action audit and run-history records are each written in one piece, so concurrent or
  interrupted writes can no longer split or fuse a line.

**Sign-in and settings**

- **The app stays signed in across restarts.** The saved sign-in is reused instead of opening the
  browser flow every launch.
- **Signing out can no longer be undone** by a token refresh that was already in progress.
- **A damaged `settings.json` is kept** as `settings.json.corrupt-<timestamp>` instead of being
  silently replaced by defaults, and settings are now saved atomically.
- **Saving Settings no longer freezes the window** while the OS keychain responds, and no longer
  discards cached fleet data unless the instance or client ID changed.
- Scripts and job history load after sign-in, re-authorization or enabling actions, not only at
  launch.
- A callback-port conflict now says another program may hold the port (Ollama uses 11434 by
  default) and that the port can be changed in Settings.

**Results, trend and exports**

- **Excel export no longer fails on large fleets.** A failure's Devices cell ends with "… and N
  more" within Excel's cell limit, and detail rows past Excel's row limit continue on
  "Patches (2)", "Patches (3)", ….
- **The Trend tab no longer mixes different scopes on one line.** Every whole-fleet run was recorded
  as filtered, and runs for different organizations or filters shared a series.
- **Run query and drill-downs are no longer ignored during an auto-refresh**; they run as soon as
  it finishes.
- **Auto-refresh keeps your selection**, dropping only rows that are no longer listed.
- A slow page, sort or group response can no longer overwrite a newer one or tick rows from a
  previous result.
- Searching for just "KB" no longer matches every patch.
- The oldest age bucket is labelled "181+ days"; a 180-day-old patch was covered by two labels.
- Patch records with no device id are no longer counted or grouped as an actionable "device 0".
- Tied entries in the Patch Failures list appear in the same order on every run.
- Exports keep the "Whole fleet" line when only severity, search or date filters are active.
- Trend deltas read "+12", not "++12", and compliance never displays as 100.0% unless it is 100%.
- Clearing Organizations resets the Locations list.
- The First seen, Script and Reboot mode dropdowns always show the value in effect.
- A custom instance URL shows Region "Custom…", and choosing Custom no longer blanks the URL.
- Export and Save ignore double clicks; a failed preset delete is reported.
- Ticking a collapsed group expands it and reports how many rows were selected.
- Device roles load on tenants with 500 or more roles.
- The first sorted or grouped page of a large fleet no longer blocks paging and export while it
  is built.
- Web demo: the Flat view works again, and preset and job-history controls are hidden.

**Accessibility**

- Keyboard focus is visible on checkboxes and controls; the results tabs work with arrow keys;
  inputs and charts are labelled; errors are announced as alerts and stay on screen longer.

### Security

- Removed unused dialog permissions from the webview.
- Rate-limit waits are capped at 60 seconds.
- The release build no longer restores a shared build cache or keeps git credentials while it
  compiles and signs, and the update-signing key is readable only by release-tag builds.
- `THIRD-PARTY-LICENSES.md` now lists the frontend's crates too; both halves ship in the app.

### Changed

- Dependencies refreshed in both crates to their latest compatible releases, all audit-clean.

## [0.14.2] - 2026-09-08

### Fixed

- **Third-party patch counts were roughly a tenth of the real figure.** Every `/queries/*` fetch
  stopped after its second page. NinjaOne names a paginated scan with a cursor whose `name` stays
  the same for the whole scan while its `offset` advances, and the client compared only the name —
  so page 2 looked like a cursor that had stalled, and paging stopped there with the rows collected
  so far returned as though they were the entire feed. OS patches were unaffected on most fleets
  because that feed fits inside the first page or two; the third-party feed runs to six figures, so
  the Patches table, the compliance rollups, both exports and the severity charts all read from the
  same truncated data. Introduced in 0.13.0.
- **A truncated fetch could no longer pass for a complete one.** A scan that genuinely fails to
  advance is now reported as an error instead of quietly returning a partial fleet, and every
  normal end of paging records how many rows and pages it read, so a figure can be reconciled
  against NinjaOne's own reports from the log.
- **Patch records were matched against field names NinjaOne does not send.** `productName`,
  `productVersion`, `vendor`, `publisher` and five others appear on neither patch schema; the two
  that carry third-party data — `title` and `impact` — are now the documented mapping, and the
  weekly API-contract check watches `impact`, which it previously could not see at all.


## [0.14.0] - 2026-09-02

### Added

- **A Trend tab — the app now has a time dimension.** Every other surface renders *now*: each query
  destructively replaced the single cached result, so "is the backlog shrinking?" and "did last
  night's window work?" — the two questions a patching team actually has — had no answer. Each
  completed query now appends one rollup line to `run-history.jsonl` (~15 KB, owner-only, trimmed
  at 4,000 lines), and the **Trend** tab charts compliance, pending patches, aged criticals and
  devices needing reboot across them. Rollups, not row snapshots: a normalized row snapshot of a
  large fleet is ~16 MB against ~15 KB here, and per-device history is a database's job. Runs that
  measured different things — another tenant, a different patch family, a filtered scope — are
  excluded from the line rather than silently averaged in.
- **Rolling diagnostic logs, and a button that reveals them.** `init_tracing` wrote to stdout
  only, which a bundled `.app` launched from Finder or an `.msi` from the Start menu discards
  entirely — so a field bug report arrived with no evidence beyond the write-path audit log.
  A daily-rotating file layer now writes to `logs/` beside `settings.json` (seven days kept), and
  **Settings → Open diagnostics folder** reveals it.
- **The action audit trail is readable in the app.** `action-audit.jsonl` has always been written
  — append-only, redacted, owner-only, before the request goes out — but nothing could read it
  back, so restarting after a batch of reboots left no in-app record that it happened. The
  **Jobs** tab now renders it under *Audit trail*, newest first. It survives a restart and
  **Clear history** (which only clears the live session list) does not touch it.
- **Unrecognised severity values are now reported.** A value NinjaOne adds that this build has no
  mapping for sinks to the bottom of the severity sort and disappears whenever the severity facet
  is active. `build_rows` now logs one line per distinct unmapped value per query — visible because
  there is now a log file for it to be visible in.
- **The NinjaOne API contract is pinned and checked weekly.** Every backend test mocks the vendor
  against hand-written fixtures, so the suite asserted what this build *believes* the API returns,
  not what it returns — and `AGENTS.md`'s instruction to verify shapes against the spec was gated
  by nothing. That is the bug class 0.13.3 shipped four fixes for. `docs/api/ninjaone-surface.md`
  is now a committed digest of the 17 endpoints and the schema fields the toolkit branches on, and
  a `ninjaone-contract` CI job re-derives it from the published spec weekly and fails on a diff.
  The digest records that `DeviceOSPatch.severity`, `.status` and `.type` are **free-form strings
  with no declared enum** — the vendor promises nothing there, which is exactly why the parsers
  must stay total.
- **`THIRD-PARTY-LICENSES.md` and `just licenses`.** `deny.toml` gated which licenses may enter
  the dependency tree; nothing produced the outbound notice. The bundle statically links 602
  crates across nine license families, most of whose terms require reproducing their copyright
  notices in a distribution. CI regenerates it and fails if the committed copy is stale.
- **Portable git hooks (`just setup`).** The conventional-commit rule, the command-parity check
  and the staleness reminders all lived in `.claude/` and fired only inside a Claude Code session
  — no git hooks were installed, `core.hooksPath` was unset, and CI linted the hook scripts
  without ever running them. `.githooks/commit-msg` and `.githooks/pre-push` now enforce the same
  rules from git, a `Conventional commits` CI job catches anyone who skips `just setup`, and the
  hooks' own self-tests run in CI.
- **A succession section in `docs/RELEASING.md`.** The minisign private key is the one
  unrecoverable asset in the project: lose it and every installed copy is permanently orphaned
  from updates. The runbook now records who holds it, who can reach it, and an annual
  restore-test — plus the known gap that nothing verifies the CI secret still matches the public
  key baked into shipped binaries.

### Changed

- **The results table is visible without scrolling.** At the app's own default window size not one
  patch row was on screen after a query: an always-expanded ~487px filter panel, the controls
  strip, the tab bar, a chip row, a scope banner and the action bar all sat above it. (The
  marketing screenshot was captured 180px *taller* than the shipped window specifically to reach
  "the first patch rows", and still cut off above them.) Three changes: the default window is
  1360×1000 rather than 1360×860 (minimum 1024×720), the Filters panel collapses itself once the
  first result lands and remembers an explicit Show/Hide choice across launches, and the action bar
  is not rendered at all when **Patch actions** is off in Settings — a read-only install was
  carrying ~95px of permanently disabled dispatch controls. The screenshot tooling now defaults to
  the app's real window size so the two cannot disagree again.
- **The action buttons now carry their own blast radius.** "Install all approved patches" and
  "Install only the selected patches" both showed a pair of buttons reading *OS* and *Software*;
  the difference between installing the three KBs you ticked and installing a device's entire
  approved backlog was carried by an 11px muted group heading and ~35 lines of README prose. The
  buttons now read **All OS** / **All Software** and **Selected OS** / **Selected Software**, the
  two untargeted ones are styled as the wider action, every button's accessible name and tooltip
  is the full sentence ("Apply all OS patches. Installs EVERY approved OS patch on each selected
  device — not just the rows you ticked."), and the confirmation dialog opens with that sentence
  before the device list.
- **The cache protocol is one type instead of four hand-written copies.** Every TTL'd slot —
  lookups, the device inventory, and both current-patch families — restated the same five steps:
  probe, single-flight gate, re-probe, sample the epoch before the fetch, store only if the epoch
  is unchanged. Prose did not keep them in step: the lookups slot was missing the epoch re-check
  until someone noticed, and never had a single-flight gate at all. `TenantCache<T>` now owns all
  five, so a fifth cache cannot be declared without the protocol. `AppState` drops from 18
  hand-managed synchronization primitives to 8 plus four cache fields.

### Fixed

- **The desktop build no longer falls back to sample data when its backend is missing.** The
  frontend decided between the real app and the demo on one un-retried `Reflect::get` for
  `window.__TAURI__` at startup, and a miss meant demo mode — a screen of invented orgs, devices
  and KBs behind a banner, in a tool whose output decides which production servers get rebooted.
  A runtime probe can only report what it found, never what the build expected, so the Tauri
  before-commands now pass `--features desktop` and `api::is_desktop_build()` makes the miss a
  hard error with an explanatory screen instead. The browser and GitHub Pages builds are unchanged
  and still demo on a miss, which is correct there.
- **A silent auto-refresh in a grouped view could strand the table on an empty page.** The
  query-completion path sized the page bound from `rows_total` unconditionally and then handed that
  index to the *group* fetch. Grouping only collapses rows, so the row-derived bound is always the
  looser one: with 40,000 rows in 400 groups, a stored page 7 is in range for rows and three pages
  past the end for groups — the grouped table rendered nothing while the pager read "Page 8 of 400".
  Both the pager and the completion path now take their bound from `util::paged_total`, and
  `fetch_groups` re-clamps once the response carries the real total.
- **A grouped view no longer fetches the flat rows behind it.** They are never rendered, so every
  auto-refresh tick spent an extra IPC round trip on them. Switching back to Flat still refetches
  page 0 through `set_group_by`, as before.
- **The audit log was written to a different directory than `settings.json`.** `settings.rs` and
  `actions/audit.rs` each resolved their own `ProjectDirs`, with different qualifiers — on macOS,
  `io.github.tiredithumans.NinjaOnePatchToolkit` versus `ninjaone-patch-toolkit`. The README and
  `docs/TROUBLESHOOTING.md` both said the two sat side by side, and both were wrong; an operator
  looking for their audit trail was sent to the wrong folder. A new `paths` module is now the only
  place the qualifier is written down, pinned by `app_dir_is_single_sourced`. Records written by
  older builds are still read, so no dispatch history is lost on upgrade.
- **The browser demo's grouped view disagreed with the backend, and nothing could tell.**
  `web-rs/src/demo.rs` re-implements grouping by hand, and its tests asserted *properties* — that
  device groups lead with the worst severity, that patch groups partition the rows — which a wrong
  implementation can satisfy. A backend test now emits its real grouping output for a shared input
  to `web-rs/tests/backend-grouping.json`, and the demo asserts byte-equality against it. That
  immediately found two divergences: a patch group inherited its first row's `offline` /
  `needsReboot`, which the backend deliberately leaves false (a patch spans many devices, so the
  header claims neither), and the demo recovered the reboot flag by looking the device *name* up in
  a side table — because the frontend's `PatchRow` mirror omitted `needsReboot` even though the
  backend has always sent it. The mirror now carries it and both halves read the same field off the
  same row.
- **Concurrent callers on a cold lookups cache now fetch once.** The slot had an epoch gate but no
  single-flight gate, so three overlapping queries each paged organizations, locations and roles
  independently. Closed by the `TenantCache` migration and pinned by
  `concurrent_lookups_on_a_cold_cache_fetch_once`.

## [0.13.5] - 2026-09-02

### Changed

- **MSRV and the pinned toolchain move to Rust 1.98** (`rust-toolchain.toml`, both crates'
  `rust-version`, the `dtolnay/rust-toolchain` SHA in all five workflows, and the prerequisite
  lines in the README, `CONTRIBUTING.md` and `docs/TROUBLESHOOTING.md`).
- **Dependencies refreshed in both crates.** Backend: `keyring` 4.1 -> 4.2, `open` 5.4.1 -> 5.4.3,
  `tauri-plugin-dialog` 2.7.2 -> 2.7.3, `tauri-plugin-updater` 2.10 -> 2.11, plus 35 transitive
  bumps; the `open` and `tokio` manifest floors were raised to the versions actually resolved
  (5.4, 1.53). Frontend: seven transitive bumps. The screenshot tooling's npm deps were already
  current.
- **The `cargo-audit` ignore list is empty again.** Both quick-xml DoS advisories
  (`RUSTSEC-2026-0194`, `RUSTSEC-2026-0195`) met the revisit condition written next to them —
  `calamine` and `plist` now resolve quick-xml 0.41 — so the entries were dropped rather than left
  to rot.

### Fixed

- Removed nine redundant `use leptos::prelude::*;` imports under `web-rs/src/app/`. Each module
  also globs `use super::*`, which already re-exports `app.rs`'s prelude import; Rust 1.98's
  `unused_imports` detects the shadowing and `web-clippy` runs with `-D warnings`.

## [0.13.4] - 2026-09-01

### Changed

- **Agent instructions split into a contract and design notes.** `AGENTS.md` shrank from 82 KB
  to under 25 KB and now states each rule in a line or two with the file and test that enforce
  it; the rationale and history moved to `docs/design/*.md`, one note per subsystem. The
  staleness hook warns when the contract passes 30 KB.
- **`rows.rs` and the frontend `util.rs` split by concern** (`src-tauri/src/rows/` and
  `web-rs/src/app/util/`), and the large inline test modules of `auth.rs`, `state.rs`,
  `commands/patches.rs`, `rows` and `util` moved to sibling `tests.rs` files. No behavior change.
- **`just verify` no longer runs `web-check`**; `web-clippy` performs the same type-check first.
  CI's frontend job mirrors the chain.
- Skills, `CONTRIBUTING.md` and the PR template point at `just verify` instead of enumerating the
  gate list, and the five skills describe the current code (the `ipc!` macro, the `web-rs/src/app/`
  modules, conditional OAuth scope, the patch-action surface).

### Fixed

- **`command-parity-check.sh` warned on every command** since the `ipc!` macro replaced the quoted
  invoke strings it looked for; it now recognizes the macro form. `.claude/hooks/test.sh` exercises
  every hook against fixed payloads so this cannot silently recur.
- Removed the `list_presets` command, which the frontend never called — the parity hook's first
  true positive once it worked (presets already ride on the settings view and the save/delete
  responses).
- The docs-staleness hook no longer asks for a README re-skim on every internal backend edit; it
  fires only for packaging, prerequisite and auth-setup surfaces.

## [0.13.3] - 2026-09-01

### Fixed

- **A device whose patch sits in the current feed as FAILED, or with no status at all, no longer
  scores as compliant.** The pending rule was an allow list (`MANUAL`, `APPROVED`, or no status), so
  any other value NinjaOne put on a current-feed record — and its own endpoint titles promise
  "Pending, Failed and Rejected" ones — counted as "not pending": the device read 100% compliant and
  the patch appeared in no rollup. It is now an exclude list: everything in the current feed counts
  unless it is `REJECTED` or `INSTALLED`. The same records now show as rows too — a FAILED one under
  the Failed status, an untyped one under Pending — where before the Compliance sheet could count a
  patch the Patches sheet could not show.
- **Compliance no longer counts devices NinjaOne cannot patch.** Switches, printers, hypervisors,
  cloud monitors and other non-Windows/macOS/Linux device classes are online and carry no patch
  records, so they scored as compliant and inflated the headline percentage by exactly the share of
  the fleet that cannot be patched — and, with no OS Type filter, opened an "(unknown)" OS at 100% in
  the by-OS table. They are now excluded from every fleet-health rollup like offline devices are, and
  the scope note on the Compliance tab, the report header and the workbook say how many:
  "Compliance covers online Windows, macOS and Linux devices only (3 offline and 12 non-patchable
  devices excluded)". The About sheet carries the count too.
- **The exports now say which filters reach which sheets.** The About sheet and the report header
  listed Status, Severity, Search and the date windows beside the Compliance and Needs Reboot
  numbers, which ignore them — a workbook filtered to Severity: Critical read as a critical-only
  backlog. Both now print the device-scope filters under "Filters (every sheet)" and the row-only
  ones under "Patch filters (Patches and Patch Failures sheets only)".
- **The Type chip is no longer struck through on the Compliance and Needs Reboot tabs.** Type does
  narrow those numbers (only the patch families the query fetched are in them), and the banner on
  the tab said so while the chip above it said "Ignored on this tab". The Type control also stays
  visible in the Filters panel on those tabs instead of being folded away with the row-only filters.
- **Signing out no longer leaves the previous session's results on screen.** The rows, selection
  and job list stayed rendered after Sign out (and after a fresh sign-in or Re-authorize) while the
  app had already dropped the data behind them, so the next page came back blank and Export
  complained there was nothing to export beside a visible table. A tenant switch now also clears the
  job list and the organization/location/role scope, which belonged to the previous tenant.
- **A dry run no longer flags the results as stale.** Previewing an action with "Dry run" ticked
  (the default) raised the "An action was dispatched — these results predate it" banner and its
  Refresh link forced a whole-fleet refetch, although nothing on any device had changed.
- **"Re-authorize" is available wherever the read-only sign-in is reported.** The link lived only in
  the action bar, which appears only once a query has returned rows; the Settings hint told the
  operator to click a button that was not on the panel. It now appears in Settings, in the Jobs
  tab's note and in the action bar.
- **A scope that names an organization, location or role the app cannot find is shown as such.**
  A preset whose organization has since been deleted, or a scope carried across a tenant switch,
  used to produce zero rows under a chip row reading "No filters — whole fleet". Unresolved ids now
  appear as "#4711 (not found)" in the chips and the scope pickers.
- **The confirmation and update dialogs now take keyboard focus.** Focus stayed on the button under
  the overlay, so Tab walked the covered page and pressing Space re-opened the plan behind the
  dialog. Both dialogs now receive focus when they open, keep Tab inside themselves, and return
  focus to the button that opened them when they close.
- **The install-history lookback is enforced on the app's side as well as the server's.** The
  exports say "Install history since <date>", so a record NinjaOne returned from outside that window
  is now dropped rather than trusted into the Failures table.

## [0.13.2] - 2026-09-01

### Fixed

- **The exported report's severity and age charts now describe the same fleet as its compliance
  sections.** Compliance deliberately excludes offline devices — they report no current patch
  records, so a zero pending count says nothing about them — and the report says so in its header.
  The "Pending patches by severity" and "Pending patch age" charts did not apply that exclusion, so
  they silently counted the excluded devices' backlog directly beneath the sentence promising they
  had been left out, and the difference was invisible on the page. Patches belonging to a device
  that is not in the scoped inventory at all no longer open their own `(unknown)` organization in
  the severity breakdown either. The same correction applies to the in-app Compliance charts, which
  are computed from the same rollups.

### Added

- **Both exports now state when their patch data was fetched**, not just when the file was
  generated. Re-running a filter recomputes over already-fetched data without a new round trip, so a
  file stamped only with its generation time could date the fleet to the moment you pressed the
  button. The HTML report prints both times in its header; the workbook gained an **About** sheet
  that carries them — it previously had no timestamp at all beyond its suggested file name.
- **Both exports now record the filters the query ran under** — organizations, locations, device
  roles, OS type and name, patch type, status, severity, search text and the date windows. Two
  workbooks taken from the same fleet, one narrowed to a single organization and one covering
  everything, were previously indistinguishable once saved, while every number in them described a
  different set of devices. Date windows are written as absolute timestamps so they still mean the
  same thing when the file is read months later, with the relative window ("last 30 days") noted in
  parentheses when that is what you picked.
- **The workbook's Patches sheet has an Offline column.** The compliance sheets state how many
  offline devices were excluded from their totals; the detail sheet now lets you find them and
  reproduce that figure by hand.

## [0.13.1] - 2026-08-20

### Security

- **Signing out now reliably ends the session.** A fleet query can run for minutes, and one that was
  still fetching when you signed out used to write its rows back into the cache *after* the sign-out
  cleared it — leaving the previous operator's patch rows readable, pageable and exportable by
  whoever signed in next on the same instance. The result cache is now version-gated the same way
  the device and patch caches already were, so a query that began before the session ended can no
  longer store after it.
- **Signing in and re-authorizing now clear the previous session too**, not just signing out. Both
  run the full browser flow, so on a shared workstation they routinely hand the app to a different
  operator — who previously inherited the last one's device inventory, patch caches, query results,
  job history and pending action approval.
- **Sign-out reports a failure instead of claiming success** when the stored refresh token could not
  be deleted. It previously always reported a clean sign-out, so a credential left on disk was
  invisible — and the next sign-in would silently reuse it.
- **The sign-in URL is no longer written to the log.** It carried the flow's anti-CSRF `state` value
  — the one thing that distinguishes the real browser redirect from anything else reaching the
  callback port — along with the PKCE challenge and the client id. Only the address is logged now.
- **A plaintext `http://` instance URL in `settings.json` is now upgraded to `https://` on load.**
  The Settings screen already refused one, but nothing enforced it when reading the file back, so a
  hand-edited value survived a restart and sent the access token — and the client secret — in the
  clear.
- **An action approval no longer survives an instance switch.** The confirmation dialog binds the
  approval to the exact devices, patches and options you approved, but not to the NinjaOne instance.
  Changing instance in Settings while the dialog was open let the approval dispatch against the new
  one, on devices you never saw. The approval is now refused instead.
- **Script credentials passed as a flag and a value are now redacted from the action audit log.**
  Only `password=secret` was caught; `-Password secret` — the PowerShell and CLI convention — went
  to disk in cleartext.
- **Exported workbooks and HTML reports are created readable by you only** (on macOS and Linux),
  matching what the action audit log already does. They carry the same fleet data — device names,
  organizations, compliance posture — and were previously written with default permissions.
- **Release builds log at `info` by default** instead of debug. Set `RUST_LOG` to turn detailed
  logging back on when diagnosing a problem.

### Fixed

- **Changing the instance while signing in no longer files the credentials under the wrong tenant.**
  A sign-in waits up to three minutes for the browser; switching instance in Settings during that
  window used to store the tokens the *old* instance issued under the *new* instance's name. Such a
  grant is now discarded with an explanation.
- **Patch state refreshes correctly after every action.** The rule for which caches to drop was
  written twice and the two copies disagreed: an apply could leave "needs reboot" stale for up to
  15 minutes, while a scan — which changes nothing — forced a full device refetch.
- **The Jobs tab and audit log now name the script an "Apply selected patches" action ran.** They
  previously recorded only the action name, and the script is configured in Settings, so there was
  no way to tell which one had run.
- **Failed-patch queries no longer drop install records that omit their own status.** They were
  labelled as installed and then filtered out, so the Failures view could silently under-report.
- **Running a query with no status selected now explains itself** instead of starting a full fleet
  fetch that could only ever return an empty table.

### Changed

- **Exports no longer freeze the patch table.** Saving a workbook or an HTML report used to copy the
  entire cached result — every row — while holding the lock the table's paging also needs, so on a
  large fleet the UI stalled for the length of the copy. Both now take a shared handle instead.
- **Faster queries and action dispatch on large fleets.** The canonical row sort no longer allocates
  two strings per row, the per-organization severity rollup no longer allocates an organization name
  per patch record, and the action audit log is written once per batch off the async runtime rather
  than reopened once per device. Saving settings no longer blocks in-flight API calls behind an OS
  keyring read.
- **Job polling is faster with many actions in flight.** Each pending job's status was fetched one
  after another, so a tick took as long as the sum of them all; they now run together.
- **The patch table re-renders more cheaply**, copying each visible row once instead of twice.

## [0.13.0] - 2026-08-15

### Added

- **Organization, Location and Device Role are now multi-select.** Each is a searchable checkbox
  picker: pick any number, or none for "all". Within a facet the selections are OR'd and the facets
  are AND'd, so "these four sites, servers only" is one query instead of four. The location list
  spans every selected organization and qualifies names that would otherwise collide (three sites
  called "HQ" are now distinguishable), and selecting a location that no longer belongs to any
  selected organization is no longer possible. Presets saved with the old single-select facets still
  load and still mean the same scope.
- **Every compliance surface now states what it covers.** The Compliance tab, the HTML report and
  both workbook compliance sheets carry a sentence naming the excluded offline devices and the patch
  families counted — the two things a bare percentage hides.

### Fixed

- **The location filter was never applied to install-history queries.** The device-filter clause was
  built as `location = <id>`, and `loc` is the only token NinjaOne's filter grammar defines, so the
  clause was rejected or silently ignored. Multi-value scopes now use the documented
  `org in (1, 2, 3)` list form as well.
- **A narrowed query could display rows from devices outside the scope.** Install-history rows were
  scoped only by the server-side device filter, and an unhonored filter clause is dropped silently
  rather than rejected. The client-side scope is now re-checked against every joined row, so it is
  authoritative and the server-side filter is only an optimization.
- **The "OS name contains" filter did not narrow the fleet-health tabs.** It is presented as device
  scope — the filter panel files it there and its chip stays active on those tabs — but was applied
  only to patch rows, so the device count, the compliance rollups, the charts and the whole Needs
  Reboot list still covered the entire fleet.
- **Compliance could report "100% compliant" beside a four-figure backlog.** Offline devices are
  excluded from the compliance denominator, but their pending patches were still counted, so an
  organization whose devices were all offline produced a row with no devices in it, a full green bar
  and a large Critical/Important count. Patches on devices outside the rollup — including orphans,
  which invented their own "(unknown)" organization — are now excluded with them.
- **99.5% no longer displays as "100%".** Compliance percentages round down rather than up, in the
  app, the Excel workbook and the HTML report, so a fleet that is not fully patched can never read as
  one that is.
- **Current patches with no reported status were missing from every rollup** while still appearing as
  rows, which understated the backlog and raised the compliance percentage. That feed is defined as
  the patches with no installation attempt, so such a record now counts as pending.
- **Dispatched actions resolved by timeout instead of by their activity.** The activity feed was
  queried with a timestamp in `newerThan`, which takes an activity *ID*, so every poll came back
  empty — indistinguishable from a lagging feed. The time bound is now applied locally. Job state
  also reads NinjaOne's actual fields: the lifecycle from `statusCode`, the verdict from
  `activityResult` (so a completed-but-failed activity is reported as a failure), and the exit code
  from `data`, which had never been read at all. Patch-apply, scan and reboot activities are now
  recognised by the correlator, which only matched script activities under a type code the API does
  not use.
- **The severity chart could overstate every band.** Segments looked their counts up by display
  label with a fallback to Unknown, so a renamed band silently drew Unknown's count twice.
- **Paging could loop forever** on an endpoint that returns a full page while echoing back an
  unchanged cursor.
- **The Failures table was missing its Patch Type column**, which both exports carried — the one
  column that distinguishes an OS failure from a third-party one, and third-party rows show
  "(no KB)". Several table headers also disagreed with the workbook and report ("Compliance %",
  "Pending Critical/Important", "Aged (past SLA)", "Device Role", "Pending Patches").
- **"N failing patches across M devices" used the fleet size** rather than the number of devices that
  actually failed, making a contained problem look fleet-wide.

### Changed

- **The Compliance and Needs Reboot tabs no longer claim the patch Type filter is ignored there.**
  It genuinely narrows those numbers — only the patch families a query fetches are in the rollups —
  so the tabs name the families instead of implying a whole-backlog figure.
- **Locations are loaded once for the whole tenant and served from cache**, so changing the
  organization scope no longer costs an API round trip per change.

## [0.12.2] - 2026-08-11

### Security

- **Credentials pasted into a script's parameters are redacted from the action audit log no matter
  how the line is spaced.** The redactor split on single spaces only, so a pasted line containing a
  tab or a newline arrived as one unsplittable token, matched nothing, and the credential was written
  to disk in cleartext.
- **The action audit log is now created owner-only (`0600`) on macOS and Linux.** It names devices,
  organizations and the operator's own parameters, and the default mode left all of that readable by
  every account on a shared or roaming-profile machine. Existing logs keep their current mode.
- **The action confirmation token and its request fingerprint are compared in constant time.** Low
  risk in practice — one single-use token at a time, expiring in five minutes — but this is the gate
  between a stale or modified frontend and a fleet-wide reboot, and a non-leaking comparison costs
  nothing.

### Performance

- **Large patch feeds are parsed once instead of twice.** Every paginated response used to be decoded
  into a generic JSON tree and then converted row by row, allocating a string for each field name of
  each row and discarding the whole intermediate. Whole-fleet queries — where the third-party feed
  alone runs to six figures of rows — now deserialize straight into their final type.
- **Queries and exports no longer stall the rest of the app while they work.** The device/patch join
  and rollups, the Excel and HTML writes, the save dialog, and the keyring write during a token
  refresh all ran on the async runtime, so a long export or a save dialog left open blocked unrelated
  work — including the background poller that resolves dispatched actions.
- **Paging a sorted patch table no longer re-sorts the whole fleet on every page.** The sort order is
  computed once and reused until the sort or the query changes, matching what grouping already did.
- **A query result holds far less memory.** Rows now share one copy of each repeated value —
  organization, device, OS, patch title, status — instead of each row owning its own; on a large
  fleet those are a few thousand distinct strings across hundreds of thousands of rows.
- **The client-side OS-name and free-text filters no longer allocate per row**, and grouping no longer
  allocates three strings per row to build its keys.

## [0.12.1] - 2026-08-10

### Security

- **Switching instance or client ID no longer destroys the sign-in you switched away from.** The
  change dropped every cache but kept the previous tenant's tokens, so the app still believed it was
  signed in, sent the old token to the new host, and the resulting rejection was treated as "this
  grant is dead" — which deletes the stored credential. The grant is now cleared as part of the
  switch.
- **Each instance keeps its own saved sign-in.** The refresh token and client secret were stored
  under one name shared by every tenant, so signing into a second instance overwrote the first one's
  credential. They are now stored per instance + client ID, and switching back finds the earlier
  sign-in still there. Existing saved credentials are migrated automatically on first launch — you
  will not be signed out by this change.

### Fixed

- **An impossible date typed into a date filter is now rejected instead of silently moving.**
  `2026-02-31` was accepted and became a day in March, so the query ran against a bound nobody
  chose.
- **A sign-in no longer ends because the server chose not to reissue a refresh token.** Servers may
  legitimately omit it and keep the existing one valid; the app discarded it, which left the session
  relying on the copy in the OS keychain — and that copy is explicitly allowed to be missing.
- **A locked keychain now says so.** It was reported as "not authenticated", which sent you to
  re-run a sign-in that could not have fixed it.
- **A stray request on the callback port can no longer kill a sign-in.** Anything arriving with a
  `state` value — a bookmark, a probe, another tool on the same port — ended the wait, and the
  sign-in then failed with "state mismatch — possible CSRF". The listener now recognises the real
  redirect by requiring both an authorization result and the exact `state` this sign-in generated,
  and answers everything else with a 404 while it keeps waiting.
- **A slow client can no longer stall sign-in.** The 10-second limit applied to each read rather
  than to the connection, so a client trickling a byte at a time held the listener open and the
  browser's redirect queued behind it until the three-minute timeout.
- **Starting a second sign-in now explains itself.** It previously failed while claiming the
  callback port with "Is another instance of this app running?", which pointed at a second copy of
  the app that did not exist — the port was held by this app's own sign-in, still waiting.
- **Job polling can no longer stop for the rest of the session.** The single-poller slot was
  released at exactly one place in the loop, so if anything else ended that task — an unexpected
  error while advancing a job, writing the audit record, or emitting progress — the slot stayed
  marked as taken. Every later dispatch then declined to start a poller, and jobs sat at "Queued"
  forever with nothing watching them. The slot now releases on every exit path.
- **Two actions sent to the same device no longer swap each other's results.** The native scan,
  apply and reboot endpoints return no job identifier, so those jobs are matched to NinjaOne's
  activity feed by "the newest matching activity on this device". With two dispatches in flight to
  one device, both could pick the same activity and report each other's exit code. An activity now
  belongs to whichever job claimed it first, and each job records its match on the first poll
  rather than re-guessing on every tick.
- **A job whose device keeps reporting activity now times out.** The 45-minute timeout was checked
  only when the activity feed returned nothing, so a job that kept matching a non-terminal activity
  stayed "Running" indefinitely — which also kept the poller alive and kept the row from ever
  being cleared out of the Jobs tab.

### Changed

- **Paging through grouped patches is no longer re-grouped from scratch on every click.** Each page
  of *By device* / *By patch* rebuilt the entire grouping — every row, hashed and sorted — while
  holding the same lock the Excel export takes. The grouping is now built once per result and
  reused, and expanding a group no longer scans the whole cache building a key string per row.
- **The HTML report's "Compliance by OS" table now matches the Excel export.** Its heading read
  "Compliance" against the workbook's "Compliance %", and it rounded percentages to whole numbers
  where every other table shows one decimal — the last table still rendering its own columns instead
  of the shared definition. It also silently dropped rows past the display cap; it now says so, like
  the failures and reboot tables do.
- **Web demo:** the Patches tab's group headers now show the offline and needs-reboot badges the
  sample data actually carries — they were hardcoded off, so those badges were unreachable in the
  demo — and its search now strips a `KB` prefix from either side, matching the app.
- **The install-history window is now shown, and adjustable, for failures too.** The "Installed
  within (days)" control appeared only when *Installed* was selected, but the window bounds the
  whole install-history pull — so a *Failed*-only query (the failure view) was silently truncated to
  it with nothing on screen saying so, and no way to widen it. It is now labelled "Install history
  window (days)", appears whenever *Installed* or *Failed* is selected, and its applied-filter chip
  reads "Install history: last Nd".
- **A failed query no longer throws away the fleet data it already downloaded.** The device
  inventory, the patch feeds and the install history were fetched together, and the first failure
  cancelled the rest — so a hiccup on the install-history call discarded minutes of completed
  whole-fleet paging and the retry started from cold. Every fetch now finishes and caches; the query
  still reports the error.

## [0.12.0] - 2026-08-07

### Added

- **"Install only the selected patches" is now a real action.** The action bar splits the apply
  buttons into two labelled groups — *Install all approved patches* and *Install only the selected
  patches* — for OS and software each. The second runs the remediation script configured in
  Settings → Patch actions and sends each device only the patches ticked **on that device**; a chip
  under the bar shows how many distinct patches would go to how many devices. Previously the only
  way to install specific patches was to pick a script by hand in the Jobs tab, which sent every
  device the same combined list.
- **The OS and Software remediation script IDs in Settings now do something.** They were persisted
  and editable but read by nothing. They gate the two new actions, and the settings help explains
  what the script must accept (`kbAllowList` for OS, `productAllowListB64` for software).

### Changed

- **Everything now dispatches from one place.** The script picker moved out of the Jobs tab and
  into the action bar on the Patches tab, collapsed behind "Run a library script…", so actions are
  launched next to the selection they target. The Jobs tab is now purely history. "Run as",
  "Restart the device after installing" and "Dry run" are shown once and apply to any script-driven
  action; each options row says which actions it reaches, since the native apply/scan/reboot
  endpoints ignore all three.

### Fixed

- **"Apply patches" no longer looks like it applies only the patches you selected.** NinjaOne's
  apply endpoint installs everything approved on the device and cannot be told which patches to
  install — so with the table grouped *By patch*, ticking one row and pressing Apply installed that
  device's whole approved backlog. The buttons are now named "Apply all …", and the confirmation
  dialog says so outright and points at the targeted action instead.
- **Software patches can now actually be targeted individually.** The software remediation path
  composed a `kbAllowList` parameter, but third-party patches carry no KB number, so the list was
  always empty and the script installed nothing. Software targets are now sent as
  `productAllowListB64` — base64-encoded, because NinjaOne splits parameters on spaces and product
  titles ("Google Chrome") contain them.
- **A script that restarts the device when it finishes is now flagged in the confirmation dialog**,
  the same way the native apply and reboot actions are.
- **"Dry run" and "Restart after installing" no longer change meaning behind your back.** Both had
  a second copy of their checkbox in the Jobs tab bound to the same setting, so toggling one
  silently changed what the other tab's buttons would do. There is now one of each.
- **"Target only the selected KBs" now sends each device its own KBs.** It previously sent every
  device the combined list from the whole selection, so a machine was told to install patches it
  did not have. The confirmation dialog lists the parameters per device, and warns when a selected
  device would be sent an empty list.
- **A hand-typed script parameter can no longer collide with another dispatch's approval.** The
  confirmation fingerprint now length-prefixes each device's parameter string; a string containing
  the internal separator could previously produce the same fingerprint as a different set of
  devices and patches.

## [0.11.3] - 2026-08-07

### Fixed

- **Switching instance mid-query no longer shows the previous tenant's patch data.** A query that
  spanned an instance change had its cached rows correctly discarded, but still handed the summary
  back to the window — so the table painted the old tenant's rows and rollups while paging, sorting,
  export and the HTML report all read the (correctly empty) new tenant's cache. The query now fails
  with an explanation and asks you to re-run. Saving a settings change that switches instance **or**
  client id also clears the results still on screen, for the same reason.
- **A patch action's effect is no longer hidden for up to two minutes by an in-flight refresh.**
  Applying patches or rebooting drops the cached patch state so the next query reads post-action
  data. If a whole-fleet fetch happened to be running at that moment, it wrote its *pre-action* rows
  back afterwards and the two-minute cache lifetime restarted on them.
- **A transient keychain problem no longer signs you out.** If the OS keychain refused a write while
  a token was being refreshed, the app discarded the freshly issued session and the next attempt
  presented an already-spent token, which forces a full interactive sign-in. The session is now kept
  and only its persistence across a restart is lost.
- **Sign-in no longer hangs when something else touches the callback port.** The loopback listener
  handled exactly one connection, so a browser preconnect, a favicon request or a local port scan
  could consume the sign-in and leave it waiting for the full three minutes. It now ignores
  non-callback connections and keeps waiting for the real one.
- **A fleet fetch that meets an unrecognized paging cursor now reports an error instead of stopping
  early.** Previously it ended quietly mid-fleet and returned a partial result that looked complete,
  which understates every compliance figure derived from it.
- **The HTML report's Needs Reboot table matches the Excel export again** — its column headings had
  drifted ("Role" vs "Device Role", "Pending patches" vs "Pending Patches").
- **The "Run as" list in the script picker reports lookup failures.** A failed fetch left the list
  empty, which looked identical to a device with no configured credentials.
- **Web demo:** with an organization selected, the Compliance tab's by-OS chart and the patch-age
  histogram now narrow with it instead of continuing to describe the whole sample fleet.
- **Settings:** a number typed above a field's maximum (for example a callback port over 65535) now
  clamps to that maximum rather than silently reverting to the previous value.

### Changed

- Concurrent queries on a cold cache now share one fleet fetch instead of each downloading the
  device inventory and third-party patch feed independently.
- Dispatching an action to many devices no longer re-copies the script, parameters and run-as
  identity per device.

## [0.11.2] - 2026-08-03

Maintenance only — **no user-facing changes**. If you are on 0.11.1 there is nothing new to see in
the app; this release exists to ship the dependency and supply-chain updates below.

### Security

- **Removed the only `unsafe` code from the base64 dependency.** base64 0.23 enables a `simd-unsafe`
  feature by default, which is that crate's sole source of `unsafe`; with it disabled the crate is
  `#![forbid(unsafe_code)]`. It exists purely to accelerate SIMD encode/decode engines that this app
  never uses — every call site uses the scalar engine — so the SIMD code was compiled into the
  shipped binary but never reached. It is now compiled out. This matters because base64 sits on the
  sign-in path (the PKCE challenge and the access token's scope claim) and on the patch-action
  confirmation path.

### Changed

- Updated `base64` (0.22 → 0.23) and the `calamine` test dependency (0.36.0 → 0.36.1).
- Refreshed the README demo screenshot.

### Fixed

- The screenshot workflow opened a fresh pull request on every release instead of updating one, and
  those pull requests could never pass their required checks. Both are fixed; this only affects
  repository maintenance, not the app.

## [0.11.1] - 2026-08-03

### Fixed

- **Signing out on its own during a query.** Every API call refreshes the access token when it is
  stale, and a query deliberately fans out many calls at once — so they could all refresh the *same*
  refresh token simultaneously. With token rotation, every loser of that race presented an
  already-used token, and the app treated the resulting rejection as "your session is dead" and
  erased the stored credential the winner had just saved. The refresh is now single-flight (one
  grant, the rest wait for it), and the credential is only cleared when the server actually says the
  grant is invalid — a rate limit, a gateway error, or a captive-portal page no longer costs you your
  sign-in.
- **The table showing one query while export and paging held another.** An auto-refresh tick
  overlapping a manual **Run query** could finish in either order, and whichever finished last won
  the cache — so the rows on screen, the rows you paged to, and the rows in an Excel export could
  come from different queries. The run you started last now wins consistently, on both sides. A query
  that spans an instance switch is discarded rather than being filed under the new tenant.
- **Patch actions: approving one thing and being able to send another.** The confirmation token did
  not cover *Include offline devices*, *Override maintenance window*, or the **Run as** identity, so
  an approval obtained with those settings still validated after they were changed. All three are now
  bound to the confirmation, and changing any of them re-opens the dialog instead of silently
  widening what gets dispatched.
- **Jobs that were dispatched but never polled.** A batch sent in the moment the job poller was
  shutting down could be left with nothing watching it, so it sat unresolved until the next dispatch
  happened to start a new poller.
- **A wrong "latest failure" and a wrong First seen sort.** Some patch records arrive with
  millisecond timestamps. The displayed date handled that, but the value used for *sorting* did not —
  so an affected row displayed the correct date while sorting as though it were thousands of years in
  the future, permanently winning "latest failure" and pinning itself to the top of a First-seen
  sort.
- **The HTML report's failure table was missing the Patch Type column** that the Excel export has
  had all along. Both now render from one shared column definition.
- **A very large day value in Settings could crash a query.** The install and SLA windows are now
  bounded (1–3650 days) at both ends.
- **The Needs Reboot tab now pages** instead of rendering every device at once, matching the rest of
  the app.
- Grouping while no query result is loaded (after signing out, or switching instance mid-request) no
  longer raises a spurious "Run a query before grouping" error.

### Changed

- The README's backend module map and several code comments described behavior the code no longer
  had; they now match what actually happens.

## [0.11.0] - 2026-07-29

### Added

- **Click a rollup number to see the rows behind it.** The Compliance and Failures tabs were
  read-only dead ends: seeing "Contoso · 63% · 41 pending Critical/Important" left you to scroll back
  to Filters, re-pick the organization by hand, tick a severity, press Run and switch tabs. Now the
  organization name in the compliance table, the KB in the failures table, and each band in the
  severity chart's legend are clickable — each one narrows the filters accordingly and drops you on
  the Patches tab showing exactly those rows. Because the fleet is already cached, this costs no
  extra requests to NinjaOne.

- **Group the Patches tab by device or by patch.** A new **View** switch above the table
  offers **Flat** (as before), **By device** — each device with its patches nested
  underneath — and **By patch** — each patch with the devices it's missing on, ordered by
  how many machines it affects. Groups expand on demand, and you can tick a whole group or
  open it and tick individual rows.

### Changed

- **Much less data over the wire.** Responses are now compressed (typically 8–12× smaller on the
  large patch feeds), the concurrent fetches at the start of a query share one connection instead of
  opening several, and the app now honours the proxy configured in macOS System Settings / Windows —
  which previously prevented some managed desktops from reaching NinjaOne at all.

- **Querying only OS patches no longer downloads the third-party catalogue.** The two patch families
  are fetched and cached independently, so a **Patch type: OS** query skips the third-party feed
  entirely — usually the largest download in a run. Widening back to **All** reuses whatever was
  already loaded.

- **Auto-refresh is no longer able to run continuously.** A refresh tick re-downloads live patch
  state, which on a large fleet can take longer than the interval itself. Ticks are now skipped while
  the window is hidden, a minimum interval is enforced regardless of what the UI requests, and the
  30-second cadence — which could never complete on a large tenant — has been removed. The remaining
  options are 1m / 5m / 15m.

- **Queries over large fleets do far less work per run.** Scoping the cached patch data to your
  selected organization/location/role used to copy every matching patch record twice — once to
  narrow it, once more to feed the compliance and severity rollups. On a fleet with six figures
  of third-party patches that was hundreds of thousands of redundant copies on every Run, refresh
  tick and filter change. The data is now read in place. No change to any number the app reports.

### Fixed

- **Grouped views were stuck on their first page.** In **By device** / **By patch**, the pager above
  the table was counting patch *rows* rather than groups, so it advertised far more pages than the
  view had and **Next** fetched rows that were never displayed — the screen simply didn't change,
  and every group past the first pageful was unreachable. The pager now counts groups ("Groups 1–100
  of 3,214") and **Next** loads the next set of group headers. Re-running a query or letting
  auto-refresh tick while grouped also used to leave the *previous* query's group headers on screen
  against the new result's totals; those are now refreshed with everything else.

- **The exported HTML report could show an empty or distorted severity chart.** Its pending-patch
  breakdown left `Security` and `Recommended` out of the total it divided by, while still drawing
  them. A backlog made up mostly of those two — the norm for third-party patches, which is where
  NinjaOne puts most of its `Security` grades — printed "No pending patches" even though the in-app
  chart showed thousands; a mixed backlog drew segments past the edge of the chart, hiding the
  lower-severity bands and overstating the widths of the rest. The chart and its total are now
  derived from the same list of bands, so they cannot disagree.

- **Legend swatches for Security and Recommended were invisible**, and **Optional and Unknown
  severities were styled identically** in the Patches table, so a patch NinjaOne graded as low
  priority looked the same as one it didn't grade at all. In the browser demo, sorting by severity
  also ranked Security and Recommended below Optional instead of above it.

- **"Aged (past SLA)" reported almost nothing, on any fleet.** The app read a field it believed was
  the patch's release date. NinjaOne's API has no such field — it exposes only the timestamp of when
  the patch data was *collected*, which is always recent — so the SLA comparison was effectively
  never true and the aged-patch count sat near zero however long a critical patch had been
  outstanding. The patch-age chart was skewed the same way. The app now measures and labels this
  honestly, as **how long NinjaOne has been reporting the patch**: the Patches column is **First
  seen**, the compliance column is **Pending past SLA**, the chart is **Pending patch age (since
  first seen)**, and the date filter reads **First seen**. Expect these numbers to be much higher
  than before — that is the backlog that was previously invisible. Patches NinjaOne has never
  timestamped now appear in their own **Unknown** age bucket instead of inflating **180+ days**.

- **A single gateway hiccup no longer discards a whole query.** Large fleets are fetched as dozens of
  sequential pages; a transient 502/503 on any one of them used to fail the entire run and throw away
  every page already downloaded. Server errors and dropped connections are now retried with backoff.
  Patch-apply, reboot and script actions are deliberately **not** retried this way — a failure there
  stays ambiguous and is reported for you to check, never silently re-run.

- **Ticking one patch no longer ticks every other patch on that device.** Selection was
  keyed on the device, so checking a single row visibly checked all of its siblings. It now
  tracks the exact rows you tick. This also fixes what was sent to a `kbAllowList` script:
  it previously received *every* KB on the device the moment one row was checked, so the
  one path NinjaOne offers for targeting specific patches could never actually be given a
  subset. Note that **Apply** itself is unchanged and still installs everything approved on
  the selected devices — NinjaOne has no per-patch apply endpoint — and third-party patches
  carry no KB at all, so they can't be targeted individually either way.

## [0.10.1] - 2026-07-29

### Fixed

- **"Sign in to run patch actions" no longer sticks after you've signed in.** The message
  explaining why patch actions were unavailable was worked out once when the app started and
  then left alone, so signing in — or enabling patch actions in Settings — never updated it.
  The action buttons stayed disabled with a stale reason until the app was restarted. The
  message is now derived from the current sign-in state each time it's shown, so it keeps up
  with every step and disappears the moment actions are genuinely available.

- **Third-party patches no longer disappear behind the Severity filter.** NinjaOne grades
  third-party software with its own vocabulary — `security`, `recommended` — and neither was
  recognised, so both collapsed into "Unknown". That sorted them below every other patch in
  the table and, worse, made them vanish entirely the moment any severity was ticked, since
  an unrecognised grade could never match a selection. Both are now first-class severities
  with their own badges and chart bands, alongside a new **Unknown** option so patches
  NinjaOne never graded stay reachable instead of being silently excluded by every possible
  filter. On a real fleet this was hiding the single largest bucket of OS patches too.

### Changed

- `Security` and `Recommended` rank below `Important`, so they sort and filter as real
  severities without entering the critical-backlog and SLA-aging figures on the Compliance
  tab — existing compliance numbers are unaffected.

## [0.10.0] - 2026-07-29

### Added

- **Patch actions — remediate from the same place you find the problem.** Tick patch rows
  and scan, apply, reboot, or run any script from your NinjaOne automation library, then
  watch each dispatch reach a terminal state in the new **Jobs** tab. Ticking a row selects
  its **device**: NinjaOne's API has no per-patch apply endpoint, so targeting specific KBs
  means running a library script that accepts a `kbAllowList` variable — the toolkit detects
  which scripts can and only offers per-KB targeting for those.
- **Off by default, and it stays that way until you say otherwise.** The feature lives
  behind **Settings → Patch actions**. Until you enable it the app requests the same
  read-only scope it always has, so an existing install is unchanged. Enabling it adds the
  `management` scope at the *next* sign-in — the app tells you when your current sign-in is
  still read-only and offers **Re-authorize**, because the OAuth refresh grant never
  re-sends the scope on its own.
- **Guardrails, enforced in the backend rather than the dialog.** Dry run is the default for
  scripts; a blast-radius cap (25 devices) and org-span cap (1) are hard blockers; offline
  devices are skipped by default, since NinjaOne queues work for them and would otherwise
  restart a machine hours later; forced reboots need a typed confirmation and a stated
  reason, which lands in NinjaOne's own activity feed. Every dispatch is written to an audit
  log before it goes out, with credential-shaped script parameters redacted.

### Fixed

- **A request that times out mid-flight is no longer re-sent.** The API client retried any
  timed-out request, which was harmless for reads but would have re-run an action. Timed-out
  actions are now reported as *Unknown* — never retried, since they may already be running
  on the device — while reads retry exactly as before.

## [0.9.1] - 2026-07-02

### Fixed

- **Results tab bar no longer overflows on narrow screens.** On a phone-width
  viewport the tab groups and the results summary ran past the panel's right
  edge (and widened the page); the row now wraps, and the summary takes its own
  line under the tabs.

## [0.9.0] - 2026-07-02

### Added

- **Sortable Patches table.** Every column header in the Patches tab is now a
  sort button cycling ascending → descending → off. Sorting covers the full
  result (it happens backend-side over the cached rows, not just the visible
  page); blank cells always sort last, Severity leads with the most urgent, and
  a new manual run returns to the default severity-first order. The web demo
  sorts its sample the same way.

- **Persistent error banner.** When a query (or a page fetch) fails, the results
  area now keeps a dismissible red banner describing the failure — previously the
  only trace was a toast that auto-dismissed after a few seconds. The banner
  clears on the next successful run.

### Changed

- **Destructive actions ask for confirmation.** Deleting a saved preset and
  **Clear stored secret** now take two clicks: the first click arms the control
  (it turns red and says so), the second fires it. Moving the pointer away or
  tabbing off disarms.

### Fixed

- **Update notes formatting.** The **Update available** window now renders the
  changelog as formatted text — section headings, bullet lists, and bold leads —
  instead of showing the raw Markdown source (`###`, `-`, `**…**`) verbatim.

## [0.8.0] - 2026-06-29

### Added

- **Compliance by OS.** The Compliance tab now has a "Compliance by OS" section — a
  per-OS compliance bar chart and table (devices, compliant, compliance %, pending
  Critical/Important, aged past SLA), grouped by each device's reported OS — so a
  lagging OS version is easy to spot alongside the existing per-organization view. Like
  the rest of the tab it reflects the selected device scope's whole pending backlog. The
  Excel export gains a matching **Compliance by OS** sheet, and the HTML executive
  report a matching "Compliance by OS" section (bar chart + table).

### Changed

- **Clearer data scope across the result tabs.** The results area now groups the tabs
  by scope tier — **Filtered results** (Patches, Failures), which honor every patch
  filter, and **Fleet health** (Compliance, Needs Reboot), which reflect the whole
  pending backlog for the selected device scope and ignore the patch filters. Each tab
  leads with a banner spelling out exactly what it shows and which filters apply, and a
  read-only chip row summarizes the filters behind the current result. On a Fleet-health
  tab the patch-tier chips grey out (they're ignored there) and the patch-filter controls
  hide entirely, so the view never implies a filter is shaping numbers it doesn't.

### Fixed

- **Filters panel on mobile.** Removed the dead space below the "Filters" title
  (the heading is now aligned with the Show/Hide toggle) and made the filter rows
  stack cleanly on narrow / phone-width viewports, where the fixed label and control
  widths previously crowded the screen.

## [0.7.0] - 2026-06-26

### Added

- **Patch failure analysis.** A new **Failures** tab rolls up FAILED installs by
  patch across the fleet — for each failing patch you see the affected-device count,
  the affected devices, and the most recent failure — so a fleet-wide install
  problem (e.g. "this update failed on 23 devices") is visible at a glance instead of
  buried in the detail rows. It populates when the **FAILED** status is part of the
  query; the Excel export gains a matching **Patch Failures** sheet with the complete
  device list.
- **Compliance charts + shareable report.** The **Compliance** tab now leads with
  charts — per-organization compliance bars, a pending-patch severity breakdown, and
  a pending-patch age histogram — above the per-org table. **Export report** saves a
  self-contained HTML executive summary (the same charts plus failure and reboot
  tables) that you can open in any browser and print to PDF for management or
  auditors. Like the Excel export, the report needs a live query in the desktop app.
- **Clearer result scope.** The filter panel now labels its **Device scope** section
  (organization / location / role / OS type — applies to every tab) separately from
  **Patch filters** (status / severity / search / dates — Patches & Failures only),
  and each results tab carries a one-line note on what scope it reflects, so it's
  obvious that the compliance and reboot rollups span the whole device scope rather
  than the narrowed patch list.
- **Live web demo.** The frontend now also runs as a browser-only demo published to
  GitHub Pages at <https://tiredithumans.github.io/ninjaone-patch-toolkit/>, backed
  by a representative fictional fleet so you can explore the UI with no install,
  account, or sign-in (and with no real fleet data exposed). It starts empty and
  lists patches when you press **Run query**, exactly like the real app, and the
  filter controls work against the sample: Organization, Location, Device Role, OS
  Type, status, severity, type, search, and the date windows all filter it just like
  a live query would; Compliance and Needs-Reboot stay representative, narrowing by
  organization. Sign-in, live NinjaOne queries, and Excel export need the native
  backend, so they're disabled in the demo. The downloadable desktop app is
  unaffected — it's the production tool, with no sample-data mode.

### Changed

- **Instant re-filtering between queries.** The device inventory and current patches
  are now fetched once for the whole fleet and cached, so changing the organization,
  location, role, OS type, severity, or patch type and pressing **Run query** re-filters
  the data on the spot instead of making a fresh round trip to NinjaOne every time —
  switching scope feels immediate. Live patch state still stays current: the existing
  **Auto-refresh** dropdown refetches on the cadence you choose, a new **↻ Refresh**
  button pulls fresh data on demand, and a "patch data as of …" stamp shows how current
  the figures are. The device list — which changes rarely — is reused for ~15 minutes,
  so an auto-refresh during a patching operation re-pulls only the patch data that's
  actually moving.
- **Faster Failed/Installed queries.** When you filter to a single install result
  (just **Failed**, or just **Installed**), the toolkit now asks NinjaOne for only
  those records instead of downloading the entire install history for the window and
  discarding the rest. On a healthy fleet — where successful installs vastly
  outnumber failures — a **Failures** query in particular pulls far less data and
  returns noticeably quicker. Large fleets also page through patch reports in bigger
  chunks (fewer round trips), trimming overall query time.

## [0.6.2] - 2026-06-25

### Added

- **Troubleshooting guide** ([docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md))
  covering sign-in hangs and callback-port conflicts, the OAuth 404
  instance/Client-ID mismatch, Native-vs-Web client setup, empty exports, blank
  location names, and keyring issues.

### Changed

- **Settings validation.** An invalid **Callback port** (`0`) or a sub-day
  **Install window** / **SLA** is now rejected with a clear message instead of
  being silently clamped, so a typo surfaces rather than quietly changing your
  configuration.

### Fixed

- **More robust API handling.** A malformed paginated response from NinjaOne now
  surfaces an error instead of silently returning a truncated result set as if it
  were complete, and previously-swallowed locations-fetch and result-cache
  failures are now logged.

## [0.6.1] - 2026-06-25

### Fixed

- **Patch Status: Failed now returns results.** A "Failed" patch is an install
  *result*, which NinjaOne reports in its patch-install history — not in the
  current-patch feed (which lists only patches with no install attempts). The query
  was looking for failed patches in the current feed, where they never appear, so a
  Failed filter always came back empty. Failed patches are now read from the
  install-history endpoints (like Installed), bounded by the same install-history
  lookback window.

## [0.6.0] - 2026-06-25

### Added

- **Collapse the Filters panel.** A Hide/Show toggle in the Filters header folds
  the filter controls away so the results table gets more room. The panel stays
  expanded by default, and Run query plus the results stay available while it's
  collapsed.

### Changed

- **Faster, lighter patch queries on large fleets.** The detail table now loads
  rows a page at a time from the backend instead of transferring the whole result
  set to the UI at once, so large queries (10k+ rows) feel noticeably snappier.
  The fleet-wide patch fetches use larger API pages to cut round-trips, and the
  per-query join, filtering, and Excel export do less redundant work. The rows,
  compliance figures, and export contents are unchanged — only how quickly they
  arrive.

## [0.5.1] - 2026-06-25

### Changed

- **Filters now read as a vertical list with inline titles.** In the Patch
  section, Type, Status, Severity, Search, and Released each sit on their own row
  with the title (e.g. "Search (KB or name):") inline to the left, aligned into a
  single column. In the Device section, OS Type and OS name contains are stacked
  the same way, while Organization, Location, and Device Role stay in the
  responsive grid.

## [0.5.0] - 2026-06-25

### Added

- **Release date filter in the Patch section.** Narrow patches by when they were
  released — relative presets (last 24 hours / 7 / 30 / 90 days) or a custom
  After/Before date range. The relative window is stored relatively, so a saved
  preset stays "last 7 days" rather than freezing to fixed dates.
- **Presets capture the full query.** Saved presets now also restore the patch
  Type, Status selection, and the install-history window, alongside the existing
  device/OS/severity facets. (Auto-refresh cadence is intentionally excluded.)

### Changed

- **Filters are grouped into Device and Patch sub-sections.** A single Filters
  panel now separates device facets (Organization, Location, Role, OS Type, OS
  name) from patch facets (Type, Status, Severity, Search, Released,
  Installed-within), with Severity directly under Status. Run query, Export, and
  Auto-refresh moved to their own controls row, and the Search field is narrower.

### Fixed

- **The Released filter's date pickers are now dark-themed and their calendar icon
  is visible.** The native date inputs now follow the app's dark color scheme, so
  the calendar popup matches the UI and the (previously dark-on-dark, invisible)
  calendar icon is light and clickable.
- **Pending patches returned no results.** NinjaOne's patch API uses `MANUAL` for
  patches awaiting approval (its UI labels them "Pending"), but the app filtered for
  the literal `PENDING`, which the API never returns — so the Status: Pending filter
  and the Compliance pending counts matched nothing. "Pending" now maps to `MANUAL`,
  and such patches display as "Pending".
- **OS Type filtering returned no patches.** NinjaOne's patch query endpoints
  ignore `class` in the device filter, so selecting an OS Type returned matching
  devices but zero patch rows (for any class). The OS Type facet is now applied
  client-side for patches via the device join.
- **The OS Type facet only appeared after sign-in.** It's a static list, so it now
  loads at startup instead of waiting for the authenticated lookups.

## [0.4.0] - 2026-06-25

### Added

- **Live query progress.** After Run query, the app shows an elapsed-time counter
  and a progress bar that estimates completion from the previous run, plus live
  record counts streamed from the backend ("loaded N records… computing rollups").
  When idle, a "Last run took Ns" hint sets expectations.
- **Severity filter for patches** (Critical / Important / Moderate / Low /
  Optional). NinjaOne's severity is its CVSS-derived band, so this doubles as a
  CVSS-band filter.
- **Patches-tab pagination** replacing the 1000-row display cap, with a clear
  "No patches matched your filters" empty state.

### Changed

- Renamed the Compliance column "Pending Crit/Imp" to "Pending Critical/Important
  Patches" for clarity.

## [0.3.0] - 2026-06-25

A correctness, security, performance, and accessibility sweep from a full review.

### Added

- Sign-in shows progress and blocks concurrent sign-in attempts.

### Fixed

- A 401 retry now actually forces a token refresh instead of resending the same
  rejected token.
- List-endpoint pagination advances by the maximum id seen and de-duplicates the
  boundary row, so an unsorted or inclusive cursor can't drop or double-count
  devices.
- The instance URL is required to be `https` (loopback may use `http`), so OAuth
  tokens and secrets can't be sent in cleartext.
- Offline devices are excluded from the compliance denominator; undated critical
  patches are flagged as aged; millisecond timestamps are normalized.
- Numeric settings/query inputs are validated and clamped; lookup and sign-out
  failures are surfaced; the cached query result is cleared on sign-out and
  instance change; server error bodies are truncated before logging.
- Accessibility scaffolding for tables, toasts, and the update dialog.

### Changed

- Performance: patch rows are built without cloning the current set, sorts use a
  cached key, and the result tables read via borrows instead of cloning. Dropped
  unused dependencies.

## [0.2.4] - 2026-06-25

### Added

- The app version is shown in the Settings panel.

### Fixed

- Organization/Location/Role selects are restored when applying a preset.
- Bare-array list endpoints paginate via `after` so fleets larger than one page
  load fully.

### Changed

- CI gains a `cargo-deny` supply-chain gate; `justfile` recipes are cross-platform.

Earlier releases (≤ 0.2.3) predate this changelog; see the
[GitHub releases](https://github.com/tiredithumans/ninjaone-patch-toolkit/releases).
