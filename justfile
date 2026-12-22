# NinjaOne Patch Toolkit — task runner
# Backend (Tauri 2) lives in src-tauri/; the Leptos CSR frontend in web-rs/.

set windows-shell := ["powershell.exe", "-NoLogo", "-Command"]

wasm := "wasm32-unknown-unknown"

# List available recipes.
default:
    @just --list

# Install the repo's git hooks (conventional-commit subjects, pre-push verify).
# Run once per clone. `core.hooksPath` is per-repository local config, so it cannot
# be committed — which is exactly why the enforcement used to live only in
# `.claude/`, and so applied only inside a Claude Code session. The `commits` CI job
# catches anyone who never runs this.
setup:
    git config core.hooksPath .githooks
    @echo "git hooks installed (.githooks). Set SKIP_VERIFY=1 to bypass pre-push."

# --- Daily development -------------------------------------------------------
# Frontend recipes pass `--config web-rs/Trunk.toml` so trunk resolves paths from
# web-rs/ without a shell `cd`, keeping them portable across sh and PowerShell.

# Run the desktop app (Tauri auto-starts `trunk serve` via beforeDevCommand).
dev:
    cargo tauri dev

# Serve the frontend on http://localhost:8080 with hot reload.
web-serve:
    trunk serve --config web-rs/Trunk.toml

# Debug frontend build into web-rs/dist.
web-build:
    trunk build --config web-rs/Trunk.toml

# Release frontend build into web-rs/dist.
web-build-release:
    trunk build --release --locked --config web-rs/Trunk.toml

# The frontend exactly as a release ships it: tauri.conf.json's beforeBuildCommand
# (release profile, wasm-opt, committed lockfile, the `desktop` feature). CI's `web`
# job runs this, so a toolchain or wasm-opt break fails a PR instead of a tag.
web-build-desktop:
    trunk build --release --locked --features desktop --config web-rs/Trunk.toml

# Release frontend build for GitHub Pages. Sets the base href to the repo subpath
# so assets resolve under https://<user>.github.io/<repo>/. The desktop build keeps
# the default "/" base — never set public_url in Trunk.toml or Tauri's webview (which
# loads from a relative dist) breaks.
web-build-pages base="/ninjaone-patch-toolkit/":
    trunk build --release --locked --public-url {{base}} --config web-rs/Trunk.toml

# --- Verification (CI gates) -------------------------------------------------

# Format both crates.
fmt:
    cargo fmt --manifest-path src-tauri/Cargo.toml
    cargo fmt --manifest-path web-rs/Cargo.toml

# Check formatting in both crates.
fmt-check:
    cargo fmt --manifest-path src-tauri/Cargo.toml --check
    cargo fmt --manifest-path web-rs/Cargo.toml --check

# Lint the backend with warnings denied.
clippy:
    cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings

# Lint the frontend (wasm target) with warnings denied, then its test code on the
# host target: the wasm build compiles no `#[cfg(test)]` module, so the suites that
# hold the IPC mirrors to the backend fixture were never linted.
web-clippy:
    cargo clippy --manifest-path web-rs/Cargo.toml --target {{wasm}} -- -D warnings
    cargo clippy --manifest-path web-rs/Cargo.toml --tests -- -D warnings

# Backend unit + integration tests.
test:
    cargo test --manifest-path src-tauri/Cargo.toml

# The remediation scripts' Pester suites (remediation/tests): the receiving end of the
# parameter contract `test` pins from the Rust side. Needs PowerShell and Pester 5+.
# `shell` picks the interpreter: `pwsh` (PowerShell 7) or `powershell` (Windows
# PowerShell 5.1, what NinjaOne runs the scripts under). CI runs both; not in `verify`,
# which is the Rust gate and must not start requiring PowerShell. `-ExecutionPolicy
# Bypass` (this process only): Windows PowerShell's client default refuses any `-File`.
[doc("Run the remediation scripts' Pester suites (shell: pwsh or powershell).")]
pester shell="pwsh":
    {{shell}} -NoProfile -ExecutionPolicy Bypass -File scripts/run-pester.ps1

# Regenerate the backend-written fixtures under web-rs/tests/ after a deliberate
# wire change (backend-ipc.json, backend-grouping.json). Their diff is the change
# to review; the frontend tests then hold the mirrors to it.
fixtures:
    UPDATE_FIXTURES=1 cargo test --manifest-path src-tauri/Cargo.toml fixture_is_current

# Backend test coverage (requires `cargo install cargo-llvm-cov`). Runs the
# instrumented suite once, prints a per-file summary, then writes an lcov report
# to src-tauri/target/lcov.info. Backend-only: the frontend's `web-test` suite
# covers only the pure `util` helpers on the host target, so a wasm-crate number
# would measure little beyond them.
coverage:
    cargo llvm-cov --manifest-path src-tauri/Cargo.toml --no-report
    cargo llvm-cov --manifest-path src-tauri/Cargo.toml report --summary-only
    cargo llvm-cov --manifest-path src-tauri/Cargo.toml report --lcov --output-path src-tauri/target/lcov.info

# Type-check the frontend for the wasm target.
web-check:
    cargo check --manifest-path web-rs/Cargo.toml --target {{wasm}}

# Frontend pure-helper unit tests on the host target. The wasm build excludes the
# #[cfg(test)] module, and the helpers under test are JS-free so they run natively
# (no wasm/browser runner). Components and js_sys-backed helpers aren't covered.
web-test:
    cargo test --manifest-path web-rs/Cargo.toml

# Run the Rust gates CI's backend and frontend jobs run, in the same order. CI
# additionally builds the frontend through Trunk (`web-build`) and runs the gates in
# docs/design/ci.md (audit, deny, licenses, hooks, actionlint, …). `web-check` is not
# in the chain: clippy runs the same type-check on the same target before its lints,
# so listing both paid for a full wasm check twice per run. The recipe stays for
# quick iteration.
verify: fmt-check clippy test web-clippy web-test

# --- Dependency policy -------------------------------------------------------

# RustSec advisory scan (requires `cargo install cargo-audit`).
audit:
    cargo audit --file src-tauri/Cargo.lock
    cargo audit --file web-rs/Cargo.lock

# License + supply-chain + bans policy (deny.toml; requires `cargo install cargo-deny`).
# `--config` sits before `check`: cargo-deny 0.20 moved it from the subcommand to
# the root, and the two spellings are mutually exclusive — this needs >= 0.20.
deny:
    cargo deny --manifest-path src-tauri/Cargo.toml --config deny.toml check licenses bans sources

# Same license/supply-chain policy for the frontend tree.
web-deny:
    cargo deny --manifest-path web-rs/Cargo.toml --config deny.toml check licenses bans sources

# Regenerate THIRD-PARTY-LICENSES.md from the dependency trees (requires
# `cargo install cargo-about`). deny.toml gates which licenses are *allowed* in; this
# is the outbound half — most of those licenses require reproducing their copyright
# notices in a distribution, and a statically linked binary distributes them all.
# Both crates ship inside one bundle (the wasm frontend is embedded in the binary),
# but they share no workspace or lockfile, so cargo-about runs once per crate and the
# two renders are concatenated: about.hbs carries the preamble and the backend,
# about-web.hbs the frontend. `--locked` so the notice describes the committed
# lockfiles, not a fresh resolution. Unix shell (CI runs it on Linux; on Windows use
# Git Bash or WSL) — PowerShell's redirection would rewrite the encoding and line
# endings and make the CI staleness check fail.
[unix]
[doc("Regenerate THIRD-PARTY-LICENSES.md for both crates (needs cargo-about).")]
licenses:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    cargo about generate --locked -c about.toml --manifest-path src-tauri/Cargo.toml -o "$tmp/backend.md" about.hbs
    cargo about generate --locked -c about.toml --manifest-path web-rs/Cargo.toml -o "$tmp/web.md" about-web.hbs
    cat "$tmp/backend.md" "$tmp/web.md" > THIRD-PARTY-LICENSES.md
    echo "wrote THIRD-PARTY-LICENSES.md"

# --- Landing -----------------------------------------------------------------

# GitHub blocks a merge only on the required checks; this waits for all of them, and
# not for a Mac GitHub never found. `--macos` (a release) waits for the Mac too and
# asks for it up to three times, which can take an hour. Needs `gh` and `jq`.
# [unix]: a bash script, run directly.
[unix]
[doc("Wait for a PR's checks and say whether it may be merged (--macos: for a release).")]
wait-checks PR *FLAGS:
    ./scripts/wait-checks.sh {{PR}} {{FLAGS}}

# --- Release / packaging -----------------------------------------------------

# Build distributable bundles (.dmg/.app, .msi/.nsis, AppImage).
build:
    cargo tauri build

# Works on a published release too. Downloads every file; changes nothing. Needs `gh`,
# `jq` and OpenSSL 3 (the one that comes with macOS cannot check the signatures).
# [unix]: a bash script, run directly.
[unix]
[doc("Check that a draft holds exactly what its tag built and that installed copies accept it.")]
verify-draft TAG:
    ./scripts/verify-draft.sh {{TAG}}

# Fails on anything that could change what the app does, whatever the commit titles
# say, and on another version of the updater.
[unix]
[doc("Check that a release differs from the latest published one only in dependency versions.")]
deps-only TAG:
    ./scripts/deps-only.sh {{TAG}}

# Regenerate bundled icon formats from the source PNG.
icon:
    cargo tauri icon src-tauri/icons/icon.png

# Unit-test the screenshot tooling (scripts/*.test.mjs) — the TLS/static-server path
# only, so it needs Node but no Chromium and no built dist, and runs in seconds. This
# is what catches a dependency upgrade breaking the capture: `selfsigned` 2 -> 5 made
# `generate` async. Run at release time (release.yml's verify job, which gates
# create-release) and on demand here; deliberately NOT in `just verify`, which is the
# Rust gate and must not start requiring Node.
# PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD: playwright's postinstall pulls a full Chromium,
# which this suite never launches — it is the browser-free half. Without it, the step
# that GATES create-release spent minutes downloading a browser to run tests measured
# in seconds. `screenshot` below sets it too and then installs Chromium explicitly.
# `npm ci` not `npm install`: it installs exactly the committed lockfile and fails if
# package.json and the lock disagree, so CI cannot silently resolve a different
# transitive tree than the one dependabot reviews.
# [unix]: `VAR=1 cmd` and `cd … && …` are sh syntax, not PowerShell (windows-shell).
[unix]
[doc("Unit-test the screenshot tooling (needs Node, not Chromium).")]
screenshot-test:
    PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm --prefix scripts ci --no-audit --no-fund
    npm --prefix scripts test

# Regenerate the README demo screenshot (docs/images/screenshot.png) by driving the
# built web demo in headless Chromium. Needs Node; first run installs Playwright +
# its Chromium (scripts/node_modules is gitignored). CI runs the same via screenshot.yml.
[unix]
[doc("Regenerate the README demo screenshot (needs Node; installs Chromium).")]
screenshot:
    just web-build
    PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm --prefix scripts ci --no-audit --no-fund
    cd scripts && npx playwright install chromium
    node scripts/screenshot.mjs

# --- Housekeeping ------------------------------------------------------------

# Remove build artifacts from both crates and the frontend dist.
clean:
    cargo clean --manifest-path src-tauri/Cargo.toml
    cargo clean --manifest-path web-rs/Cargo.toml
    trunk clean --config web-rs/Trunk.toml
