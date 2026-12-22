#!/usr/bin/env bash
# PostToolUse hook for `Write` / `Edit`. Reads the hook payload from stdin and
# tells Claude when a user-facing surface (packaging config, prerequisites, the
# auth flow) was edited while README.md was not.
#
# This is the README counterpart to `agents-md-staleness-check.sh`. AGENTS.md is
# the agent contract; the README goes stale a different way (a new command →
# Features gap, a tauri.conf.json change → packaging-doc gap, etc.).
#
# Exits 0 always — this hook never blocks. The text goes out as
# `additionalContext` JSON on stdout: stderr from a hook that exits 0 never
# reaches Claude.

set -uo pipefail

payload=$(cat 2>/dev/null || true)
[ -z "$payload" ] && exit 0

if ! command -v jq >/dev/null 2>&1; then
  exit 0
fi

file=$(printf '%s' "$payload" \
  | jq -r '.tool_response.filePath // .tool_input.file_path // empty' 2>/dev/null)
[ -z "$file" ] && exit 0

project="${CLAUDE_PROJECT_DIR:-$PWD}"
case "$file" in
  /*) rel="${file#"$project"/}" ;;
  *)  rel="$file" ;;
esac

# Doc files themselves and the agent-contract files don't trigger a docs
# reminder — AGENTS.md has its own hook.
case "$rel" in
  README.md|AGENTS.md|CLAUDE.md) exit 0 ;;
  docs/*) exit 0 ;;
esac

# Skip tests, generated artifacts, and lockfiles. Editing these almost never
# requires a prose-doc update.
case "$rel" in
  *_test.rs|*/tests/*|tests/*) exit 0 ;;
  target/*|*/target/*) exit 0 ;;
  dist/*|*/dist/*) exit 0 ;;
  *.lock) exit 0 ;;
esac

# Map the edited path to the README section most likely to lag behind. Only the
# packaging / prerequisite / auth-setup surfaces are listed: source modules used
# to be here too (commands, rows, filter, export), but most edits there are
# internal and the reminder fired on nearly every backend change, which is how a
# one-line hint becomes noise the agent learns to skip. The PR template carries
# the docs checkbox for the rest. Workflows are not listed either: README names no
# CI gate, and agents-md-staleness-check.sh points at docs/design/ci.md for those.
hint=""
case "$rel" in
  src-tauri/src/auth.rs)
    hint="README.md (NinjaOne setup / Security)"
    ;;
  src-tauri/tauri.conf.json|src-tauri/build.rs)
    hint="README.md (Build & verify)"
    ;;
  justfile)
    hint="README.md (Run / Build & verify)"
    ;;
  src-tauri/Cargo.toml|web-rs/Cargo.toml|rust-toolchain.toml)
    hint="README.md (Prerequisites)"
    ;;
  *)
    exit 0
    ;;
esac

cd "$project" 2>/dev/null || exit 0

# Stay silent if README.md is already modified — the agent is already updating
# prose.
[ -n "$(git status --porcelain -- README.md 2>/dev/null)" ] && exit 0

jq -cn --arg text "[docs-check] $rel was edited. $hint describes it and is unchanged in the working tree." \
  '{hookSpecificOutput: {hookEventName: "PostToolUse", additionalContext: $text}}'
exit 0
