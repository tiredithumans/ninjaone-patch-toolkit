---
name: release
description: Prepare and publish a new release — bump version across the manifests, verify, tag, and push (the release workflow builds the installers). Use when the user says "release", "bump version", or asks to publish a new release.
argument-hint: "[version bump type: patch, minor, major]"
---

# Release — version bump → verify → tag → push

Pushing a `v*` tag triggers `.github/workflows/release.yml`: a guard job checks the tag against
the three manifests and the changelog, a verify job runs `just verify` + `just screenshot-test`
on the tagged commit, then the bundles are built and uploaded to a **draft** GitHub release.
The gate rationale is `docs/design/ci.md`. The signing-key runbook is the owner's and is kept out of
this public repository: ask, don't write one here.

## 0. Determine the bump type

- Argument given → use it.
- Otherwise from the commits since the last tag: breaking (`!` / `BREAKING CHANGE`) → major;
  any `feat:` → minor; only `fix:` / `chore:` / `deps:` → patch.

## 1. Branch, then bump the three manifests in lockstep

Branch before editing: after the bump the pull fails if a Dependabot merge moved a lockfile.

```bash
git checkout main && git pull origin main
git checkout -b release/v<X.Y.Z>
```

The `versions` CI job and the release guard both fail on drift:
- `src-tauri/Cargo.toml` → `[package] version`
- `src-tauri/tauri.conf.json` → top-level `version`
- `web-rs/Cargo.toml` → `[package] version`

Then refresh both lockfiles so they record the crate's own new version. Any build does it
(`just verify` below is enough); there is no `cargo update --precise` step for a path crate.
Confirm with `git diff --stat` that both `Cargo.lock` files changed.

Regenerate the license notice: `just licenses` (needs `cargo-about`). Dependency bumps since
the last release (Dependabot's auto-merged ones included) leave it stale on purpose; the CI
`Third-party licenses` job fails a `release/*` PR whose copy is stale, and `release.yml`
refuses the tag.

## 2. Roll the changelog

`release.yml` publishes the `CHANGELOG.md` section for the tagged version as the release body
**and** as the updater manifest's `notes` (what the in-app update window shows):

- Rename `## [Unreleased]` to `## [<X.Y.Z>] - <YYYY-MM-DD>` and add a fresh empty
  `## [Unreleased]` above it.
- The section must be non-empty and its heading must equal the tag minus the `v`; the guard
  job fails the run otherwise.
- Before rolling, trim it to what a user notices: one line per entry, related entries merged,
  and for a large release a one-sentence headline above the groups. It is what the in-app update
  window shows.

## 3. Verify

- `just verify`. Stop on any failure.
- `just screenshot-test` (release.yml runs it too; catches a broken capture tool before the
  release exists).
- Optional: `just build` to confirm bundles build locally.

## 4. Land the bump, then tag the merged commit

`main` is protected, so the bump lands through a PR like any other change, and the tag goes on
the commit that CI verified on `main` — not on a local commit that may never merge as-is.

```bash
git add src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/tauri.conf.json web-rs/Cargo.toml web-rs/Cargo.lock CHANGELOG.md THIRD-PARTY-LICENSES.md
git commit -m "chore(release): v<X.Y.Z>"
git push -u origin release/v<X.Y.Z>
gh pr create --base main --title "chore(release): v<X.Y.Z>" --body "Version bump and changelog roll for v<X.Y.Z>."
just wait-checks <num> --macos   # every check, macOS too; up to 90 minutes, so in the background
git fetch origin main && git log --oneline HEAD..origin/main   # prints nothing, or do not merge yet: see below
gh pr merge <num> --merge --delete-branch

git fetch origin main
git tag -a v<X.Y.Z> -m "release v<X.Y.Z>" "$(gh pr view <num> --json mergeCommit --jq .mergeCommit.oid)"
git push origin v<X.Y.Z>
```

**Exit 2 of `wait-checks`** means that all else is green and GitHub had no Mac in three tries. Do
not merge: ask the owner whether to try again later or to release without that check. A break only
a Mac shows would then turn up in `release.yml`, after the tag, and spend the version.

`main` can move while the PR waits: Dependabot's PRs merge by themselves, and GitHub does not ask
for an up-to-date branch. The changelog section then misses a change, and if a lockfile moved the
license notice is stale and `release.yml` refuses the tag. So when that `git log` prints anything:
`git merge origin/main` (a conflict in `CHANGELOG.md` is normal: what `main` added goes into this
version's section), `just licenses` again, a changelog line if what came in needs one, commit, push,
and run `just wait-checks <num> --macos` again. For the same reason the tag names the PR's merge
commit, not whatever `main` is by then.

Push the one tag by name. `--tags` pushes every local tag, including stale or experimental
ones, and each `v*` tag starts a release run.

## 5. Verify the draft

Wait until the whole `release.yml` run is green, `update-test` included: the draft is there before
that job has shown that the new version can still update itself. Then:

```bash
just verify-draft v<X.Y.Z>    # prints ok or FAIL for each check
```

Any `FAIL` means the draft is not published.

## 6. Publish — only on the owner's word

The one exception is the maintenance run's own dependency-only draft, under the "Publish" rule in
`.claude/skills/maintain` §4. Drafts are never "latest", so the auto-updater ships nothing until:

```bash
gh release edit v<X.Y.Z> --draft=false --latest
```

## Output format

```
release: bumping to v0.14.0 (minor)

✅ just verify + just screenshot-test passed
✅ bumped src-tauri/Cargo.toml, src-tauri/tauri.conf.json, web-rs/Cargo.toml → 0.14.0 (both lockfiles refreshed)
✅ THIRD-PARTY-LICENSES.md regenerated
✅ CHANGELOG rolled: [Unreleased] → [0.14.0] - 2026-09-01
✅ release PR #<num> merged after every check passed
✅ tagged v0.14.0 on main and pushed the tag — release.yml building bundles

🔗 https://github.com/tiredithumans/ninjaone-patch-toolkit/releases (draft)
```

## Failure handling

- Gate fails → stop, report the output.
- Tag already exists (locally or on the remote) → report; never force-move or re-push a tag.
- A bundle job is `cancelled` with the annotation "not acquired by Runner" → GitHub had no macOS
  machine for it and nothing failed. `gh run rerun <run> --failed`, up to three times ten minutes
  apart, and again later if that is not enough: the finished bundles stay on the draft, and the
  tag is not spent (v0.24.2 finished on its third attempt).
- Guard or verify job fails → the tag is spent. Delete the draft release if one was created,
  land the fix through a PR, and release it as the **next patch version** with a new tag. Never
  move or delete-and-recreate a pushed `v*` tag: the updater and anyone who fetched it have
  already seen it.
