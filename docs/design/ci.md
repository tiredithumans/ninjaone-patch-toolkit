# CI-only gates

Contract lines: [AGENTS.md → Verification playbook](../../AGENTS.md#verification-playbook).
Workflows: `.github/workflows/{ci,codeql,dependabot-automerge,release,update-test,screenshot,pages}.yml`; recipes in `/justfile`.

`just verify` is the local gate and runs every Rust step `ci.yml`'s backend and frontend jobs run,
in the same order. **Keep it that way** — a CI sequence that quietly differs from the documented
one is how the two drift. The one step those jobs add is the frontend's Trunk build
(`just web-build-desktop`: `tauri.conf.json`'s `beforeBuildCommand` verbatim — release profile,
wasm-opt, `--locked`, the `desktop` feature — so the build a release ships first runs on a PR,
not after the tag). The gates below run only on GitHub (or
are measurement-only), so a green local `verify` can still fail CI in exactly these ways.

## Which jobs an event runs (`changes` job)

`ci.yml` always triggers, and its `changes` job decides what each event needs, so required checks
always post (a job skipped via `if` reports success; a `paths-ignore` on the trigger would leave
them pending forever):

- **`code`** — a PR that touches only docs (`docs/`, `*.md`, `LICENSE-*`) skips the Rust and
  WASM jobs; the `Backend (src-tauri)` aggregate turns the skipped matrix into one passing check.
  A push to `main` and a manual dispatch always build. The **weekly cron never builds**: it exists
  for `cargo-audit` and the NinjaOne contract, and the commit it would build already passed.
- **`contract`** — see the NinjaOne contract section below.

`fmt-check` runs on the Linux leg only (formatting is target-independent); clippy and tests run
on all three OSes. Every job carries a `timeout-minutes`, so a hung runner fails in minutes
instead of holding the 6-hour default.

## Which checks are required on `main`

Branch protection requires six: `Backend (src-tauri)` (the aggregate), `Frontend (Leptos/WASM)`,
`actionlint`, `cargo-audit`, `cargo-deny` and `Third-party licenses`. The rest of `ci.yml`'s PR
jobs (Pester, shellcheck and the hook self-tests, commit subjects, manifest versions, the NinjaOne
contract) report on a PR but do not block its merge; the `changes` job and the per-OS backend legs
are not required by name, but they block through the aggregate. That includes a macOS leg GitHub
never found a machine for: it ends `cancelled`, turns the aggregate red, and needs a re-run, not a
fix (`land` skill, step 4). `main` does not require an up-to-date branch, so a green PR can merge
on checks that ran against an older `main`. Coverage and CodeQL do not run on PRs at all. So a
skill that merges waits for every check, not with `--required`; waiting on the required ones alone
would merge past a red Pester run. The list is a repository setting, not a file:
`gh api repos/{owner}/{repo}/branches/main/protection/required_status_checks` is the authority.

## Coverage (measurement-only; `coverage` job)

`just coverage` (cargo-llvm-cov, backend only). No minimum threshold is enforced yet, so a dip
never fails the build; the CI job publishes `lcov.info` as an artifact and a per-file summary on
the run page.

## Dependency audit (CI-enforced; optional locally)

`just audit` (RustSec advisories, both lockfiles) + `just deny` / `just web-deny` (licenses +
supply-chain sources + bans via `deny.toml`). `ci.yml` runs these as the dedicated `audit` and
`deny` jobs, and `cargo-audit` is a **required check** on `main` — so these are gates, not advice.
`just verify` deliberately does **not** chain them (they hit the network and the advisory DB
moves under you), which is the one way a green local `verify` can still fail CI. Accepted
advisories live in `.cargo/audit.toml` (justification + revisit note required).

## Third-party licenses (`licenses` job)

The outbound half of the license policy: `THIRD-PARTY-LICENSES.md` reproduces the notices of
every crate statically linked into the bundle, from **both** trees (the wasm frontend is
embedded in the binary). `just licenses` runs cargo-about once per crate — they share no
workspace or lockfile — with `about.hbs` (preamble + backend) and `about-web.hbs` (frontend),
against the committed lockfiles, and concatenates the two; this repo's own `publish = false`
crates are ignored so the file does not churn on a version bump. The job first runs
`scripts/check-license-lists.sh`, which fails when about.toml's `accepted` and deny.toml's
`allow` lists disagree, then re-runs the recipe, which fails on a license about.toml does not
accept. A diff fails only a `release/*` PR; on any other PR it is a notice. The notice matters
in what ships, and failing every dependency bump on it kept Dependabot PRs from auto-merging
(`dependabot-automerge.yml`, grouped minor and patch only — a 0.x "minor" is a breaking bump for
Cargo, arrives ungrouped and waits for a reader: a person, or the maintenance run once it is 30
days old). The release skill regenerates the file (the maintenance run too, in its own lockfile
PRs), and `release.yml`'s `verify` job refuses a tag whose copy is stale. The recipe is `[unix]`: PowerShell redirection would
rewrite encoding and line endings. The file ships inside every installer as a bundle resource
(`bundle.resources` in `tauri.conf.json`, installed beside the executable's resources as
`THIRD-PARTY-LICENSES.md`): the notices have to reach whoever receives the binary, and a copy
only in the repository did not.

## NinjaOne API contract (`ninjaone-contract` job)

Every backend test mocks NinjaOne with hand-written fixtures, so the suite proves what the build
*believes* the API returns. This job fetches the vendor's published OpenAPI spec, re-derives the
digest of the surface we consume (`scripts/ninjaone-spec-digest.py`) and fails when it differs
from `docs/api/ninjaone-surface.md`. A schema the script lists that the spec no longer contains is reported in the digest under "Not
found in this spec revision". A failure is a prompt to read the diff, not necessarily a
break. It depends on a URL this repo does not control, so it runs on the weekly cron and on
manual dispatch, and on a PR or push only when `docs/api/`, `src-tauri/src/api/`, the digest
script or `ci.yml` changed — a vendor outage cannot block unrelated work.

A maintenance run does not count a red one as a red `main`, because the vendor moved and nothing
here broke: it reports what drifted and carries on, releases included. The app people already have
talks to the changed API too, so holding a fix back protects nobody. A PR that touches `ci.yml` but
neither `docs/api/` nor the digest script cannot have caused the red, and the run may merge it
(`maintain` skill, §0; #299 was such a PR).

`Activity.statusCode` is NinjaOne's whole activity vocabulary (700+ values) and is digested as a
count, which would let a rename of a code the job resolver matches pass unseen. So the codes the
resolver names (`DEPENDED_STATUS_CODES`, kept in step with `actions::is_run_code`,
`native_run_codes` and `model::NATIVE_END_CODES`) each get a present/absent line, and the
`activityType` enum that `actions::is_action_activity` matches is listed in full.

## Repo-tooling gates (`shellcheck`, `actionlint`, `commits` jobs)

- **shellcheck** lints `.claude/hooks/*.sh`, `.githooks/*` and `scripts/*.sh`, then runs
  `.claude/hooks/test.sh` — the hooks' own self-tests, since a hook that parses but decides
  wrongly fails silently.
- **actionlint** checks every workflow (pinned release, verified by checksum; it also runs
  shellcheck over `run:` blocks).
- **commits** applies the `.githooks/commit-msg` Conventional Commits rule to a PR's commits,
  for contributors who never ran `just setup`. PR-only: PRs land as merge commits, so every
  non-merge commit on `main` already passed it.

## Remediation scripts (`pester` job)

The Pester suites in `remediation/tests` are the scripts' half of the parameter contract
(`remediation/tests/fixtures/parameter-contract.json`; the Rust half is
`build_parameters_matches_the_reference_script_fixture` in `just test`). Nothing ran them before
this job, so the fixture bound one side only, and a `shutdown.exe` call that Windows rejects
shipped in the software script. The job runs on Windows, under Windows PowerShell 5.1 (what
NinjaOne runs the scripts with) and PowerShell 7, with Pester pinned (`Install-Module
-RequiredVersion`, per interpreter, since each has its own module path). Both legs call
`just pester <shell>`, which runs `scripts/run-pester.ps1`. Gated on `changes.code` like the Rust
jobs. Locally: `just pester` with Pester 5+ installed; it is not in `verify`, which must not need
PowerShell.

`scripts/run-pester.ps1` imports Pester with `Import-Module`, not `#Requires -Modules`: with that
line, `pwsh -File` exited 0 whatever the script's own `exit` said, so a failing run would have
passed. It reads the verdict off the run result rather than Pester's `Run.Exit`.

## CodeQL (GitHub-side)

Rust security queries, build-mode `none` (`.github/workflows/codeql.yml`), plus a light job for the
`actions` pack (the workflow files) and `javascript-typescript` (`scripts/*.mjs`), neither of which
needs a build.

## Manifest versions (GitHub-side)

The `versions` job in `ci.yml` checks that `tauri.conf.json`, `src-tauri/Cargo.toml` and
`web-rs/Cargo.toml` carry the same version on **every PR**. `release.yml`'s guard also compares
them against the tag, but only under `if: startsWith(github.ref, 'refs/tags/')` — i.e. after the
tag and its irreversible release run have been pushed. The two crates share no workspace, so the
version is bumped by hand in three places on every release.

## Screenshot tooling (release-only)

`just screenshot-test` runs `scripts/*.test.mjs` (node:test) over the capture tool's
TLS/static-server path: browser-free, no built dist, seconds. It runs in **`release.yml`'s
`verify` job only** — not in `ci.yml`, not in `just verify` (which is the Rust gate and must not
start requiring Node). Placed there because `create-release` `needs:` that job, so a tool broken
by a dependency bump refuses the release rather than surfacing afterwards: `screenshot.yml` fires
on `release: published`, i.e. once the release already exists and a failure only means the README
image silently fails to refresh. That is the exact hole `selfsigned` 2 → 5 fell through —
`generate` became async and the un-awaited call handed `undefined` key/cert to the HTTPS server.
The trade-off is deliberate: a break now lands on `main` green and is caught at tag time instead
of in review.

**The refresh PR's checks need a person to start them.** `screenshot.yml` opens it as
`github-actions[bot]`, and GitHub does not start a bot PR's checks by itself: close and reopen the
PR from a user account (#304), or approve the waiting runs. Dispatching `ci.yml` from the workflow
does not help. It was merged in #140 and reverted in #142: branch protection counts only runs that
belong to the pull request, so #141 stayed blocked with every dispatched check green. The one way
to automate it is the `SCREENSHOT_PAT` secret the workflow already reads.

## Release gate (GitHub-side)

`release.yml`'s `verify` job runs `just verify` on the tagged commit and `create-release` `needs:`
it, so a release cannot be cut from a commit that fails the gates. This is not redundant with
`ci.yml`: a tag can point at any commit — one that never went through a PR, or a `main` that went
red since its last green run — and `release.yml` also accepts `workflow_dispatch` on an arbitrary
ref. Without it, signed bundles that the **auto-updater distributes to every install** could be
built from an unverified commit, which is the least reversible thing in this repo. One OS, not the
matrix: the per-OS legs already ran at PR time.

## Checks on a draft release (`just verify-draft`, `just deps-only`)

Publishing is the step that reaches every install, so two scripts look at a release before it. They
download and compare, change nothing and never start an installer. Both must exit 0 before a release
is published without a person reading it.

- **`just verify-draft vX.Y.Z`** asks whether the release holds exactly what its tag built: the
  build run, the 14 files, the notes, all of `latest.json` but its date, each `.sig`, and the
  attestation that `release.yml` signs for every file. The signatures are checked with the key in the
  latest **published** release, because that is the key installed copies trust; a wrong key in the
  draft would otherwise be found by users whose updates stopped. Releases up to v0.25.2 have no
  attestation, so they fail. The installer names and the platforms in `latest.json` are a table in
  the script, so a new bundle type or architecture goes there too.
- **`just deps-only vX.Y.Z`** asks whether anything but dependency versions changed since the latest
  published release. It reads the files, not the commit titles. Three versions fail it on purpose:
  tauri-action and the Tauri CLI write and sign the installers, and `tauri-plugin-updater` installs
  the updates, which no test does.

`src-tauri/tests/release_checks.rs` breaks one thing at a time and expects each script to refuse it.
It is part of `just test` on Linux and macOS and makes real signatures, so it needs `jq` and OpenSSL
3 or newer there; the `openssl` that comes with macOS is LibreSSL and cannot.

## Token and cache exposure in the publishing workflows

Build scripts, proc-macros and npm install scripts run arbitrary third-party code, so a job that
compiles or installs holds only the permissions it must:

- Workflow defaults are `contents: read`; the jobs that publish raise their own (`release.yml`'s
  `create-release`/`build`, `pages.yml`'s `deploy` — the only job with `pages: write` — and
  `screenshot.yml`'s `publish` job).
- Two jobs hold `id-token: write`: that `deploy`, and `release.yml`'s `build`, whose last step signs
  where its files came from (`attestations: write` goes with it). A hostile crate in that job could
  sign a false statement. It could already change the app and read the updater's key there, so a
  signing job of its own would protect nothing more.
- `update-test.yml` holds `contents: write` too, because a read-only token cannot see a draft.
  Only its download step gets the token, and it checks out no code.
- Checkouts in those workflows use `persist-credentials: false`, so no token sits in
  `.git/config` while dependencies build.
- `screenshot.yml` is two jobs so the write token never shares a runner with third-party code:
  `capture` (read-only, no secrets) builds the demo, runs Playwright and uploads the image as an
  artifact; `publish` checks out main, downloads the image and runs only git and `gh`, with the
  token handed to the push step alone and git hooks disabled there.
- The bundle `build` job in `release.yml` signs with `TAURI_SIGNING_PRIVATE_KEY` in the same
  step that compiles (tauri-action does both), so it restores **no** rust-cache (a cache is
  state other runs wrote) and builds only from the committed lockfiles (`trunk build --locked`
  in `beforeBuildCommand`, a `cargo fetch --locked` preflight). The Tauri CLI is pinned to an
  exact version through `tauriScript`; left unset, tauri-action installs the newest 2.x from npm
  inside this step. It is not lockfile-pinned and Dependabot does not see it: bump it by hand. The job declares
  `environment: release`; the key's secrets belong to that environment, whose deployment rule
  admits only `v*` tags. Moving the secrets there is a repo setting — see
  [RELEASING.md](../RELEASING.md).
- `rust-toolchain.toml` pins the same patch toolchain (`1.100.1`) the workflows install, so the
  components CI adds land on the toolchain the build actually uses.
- Dependabot proposes a version only after a 7-day `cooldown` (every ecosystem in
  `dependabot.yml`; security updates are exempt). Grouped minor and patch PRs auto-merge
  once the required checks pass (above; a red Pester or shellcheck does not stop one), and
  the next release compiles them with the signing key in the environment, so the cooldown is the
  window in which a malicious publish can be yanked before it reaches a signed bundle. GitHub's
  own default is three days.

## Auto-update packaging

`createUpdaterArtifacts` is **off** in the base config (so local `just build` needs no signing
key) and enabled only in the release via `--config src-tauri/updater-build.json`. The minisign
**public** key is committed in `tauri.conf.json`; the **private** key + password are GitHub
secrets (`TAURI_SIGNING_PRIVATE_KEY[_PASSWORD]`). Updates apply only from a build that already
contains the updater, and only once a release is **published** (a draft isn't `latest`). The notes
shown in `UpdateSplash` come from `CHANGELOG.md`: `release.yml` extracts the tagged version's
section and passes it to tauri-action as `releaseBody`, which becomes both the GitHub release
body and `latest.json`'s `notes`. Add user-facing changes under `## [Unreleased]` in
`CHANGELOG.md`; the release skill rolls it to the version heading at tag time. Key handling and
rotation: [RELEASING.md](../RELEASING.md).

## Update test (`update-test.yml`)

An install that can no longer update cannot be repaired by a release, so `release.yml` ends by
starting the bundles it just built, one per OS, with `--test-updater`
(`commands::update::test_updater`). The app fetches the live feed over its own TLS, downloads the
release named there, checks the signature with its own key and then has to refuse the same file with
one byte changed. It installs nothing and opens no window. That release is the one before the
draft, so the version check is off for this one updater. The switch takes no address and no key.

It runs on every tag, so nobody has to work out whether a dependency bump reached the updater, TLS
or the HTTP client. A red leg makes the release run red, and such a draft is not published. The
bundle address in `latest.json` is on `api.github.com`, which allows 60 requests an hour per
address without a token, so a leg can fail for that alone: `gh run rerun <id> --failed` repeats it
without building again. Red three times is no accident: do not publish before the cause is known.

Not covered: the install step, the restart, the button, and whether installed copies can take the
new release. After publishing, `gh workflow run update-test.yml -f tag=<the release before>` shows
the last one: the old app reads the new feed with its old key.
