---
name: land
description: Land the current working-tree changes on main — branch, conventional commits, push, PR, merge, branch cleanup. Use when the user says "land it", "land this", "ship it", or asks for the full commit → PR → merge flow.
argument-hint: "[optional scope hint or PR title]"
---

# Land — commit → push → PR → merge → cleanup

Land the current changes on `main` end to end, without stopping to ask between steps. If
arguments were passed, treat them as guidance (what to include, scope hint, or PR title). Stop
and ask only if the working tree mixes clearly unrelated work and the split is ambiguous, or if
a gate fails.

## 0. Preflight

- `git status --short` and `git log origin/main..HEAD --oneline`. Nothing to commit **and**
  nothing unpushed → report "nothing to land" and stop.
- **Gates:** Rust source changed (`src-tauri/`, `web-rs/`) → `just verify`, stop on failure.
  `.claude/hooks/` or `.claude/settings.json` changed → `.claude/hooks/test.sh`. Changes limited
  to docs, skills or `.github/` skip verify — say so in the PR test plan. The local gates are
  the fast loop; every CI check on the PR is the gate the merge waits for (step 4).
- User-facing change without a `CHANGELOG.md` `[Unreleased]` line → add one before committing:
  one line, what the user sees or can now do, under Added / Changed / Fixed — no mechanism or
  history (that goes in the PR body).

## 1. Branch

- On `main`? `git checkout -b <type>/<short-slug>` where `<type>` is the dominant
  conventional-commit type. Already on a topic branch? Stay on it.

## 2. Commit

- One concern per commit, Conventional Commits (`<type>[(scope)][!]: <description>`; scopes
  `desktop`, `web`, `api`, `auth`, `actions`, `export`, `filter`, `settings`, `ci`, `docs`,
  `release`). Pass multi-line
  bodies with the `-m "$(cat <<'EOF' … EOF)"` heredoc form; the validator hook understands it,
  including double quotes inside the body.
- Stage explicitly (`git add <paths>`), never a blind `git add -A`.

## 3. Push + PR

- `git push -u origin <branch>`
- `gh pr create --base main --title "<conventional subject>" --body …` — body is `## Summary`
  (what + why, bulleted) and `## Test plan` (checkboxes for what was *actually* run; an unchecked
  box is better than a false one).

## 4. Merge + cleanup

- `just wait-checks <num>` — waits for **every** check, not only the required ones: GitHub would
  merge past a red Pester, shellcheck, commit-subject, version or NinjaOne contract job
  (`docs/design/ci.md` lists what is required). It may be started as soon as the PR is open.
  Exit 0 → merge. Exit 1 → it names the check that failed: stop and report it; do not merge around
  it. (A maintenance run has one exception, a red NinjaOne contract job the PR cannot have caused:
  `maintain` skill, §0.)
- "without a macOS result" in its last line is fine. GitHub is short of Macs, so the macOS job holds
  a merge only when it ran and failed. Do not re-run it. A `release/*` PR is the exception: the
  `release` skill waits for the Mac.
- `gh pr merge <num> --merge --delete-branch` — merge commits; the command also checks out
  `main`, fast-forwards it, and deletes the local branch.
- `git fetch --prune`, then `git worktree prune`, then `git branch -d <name>` for each local
  branch `git branch -vv` marks `: gone]`. `-d` refuses unmerged work: leave those branches and
  list them in the report.
- Confirm `git status` is clean on the updated `main`, report the PR URL and merge commit.

## Failure handling

- Commit blocked by the validator hook → fix the message; never `--no-verify`.
- A gate fails → stop, report the output, do not push.
- PR not mergeable (conflict, branch protection) → stop and report; never force-push or use admin
  overrides.
