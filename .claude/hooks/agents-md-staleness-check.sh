#!/usr/bin/env bash
# PostToolUse hook for `Write` / `Edit`. Reads the hook payload from stdin and
# tells Claude when a structural file was edited while the agent doc that
# describes it was not.
#
# Exits 0 always — this hook never blocks. The text goes out as
# `additionalContext` JSON on stdout, because Claude Code shows Claude nothing
# that a hook which exits 0 writes to stderr.

set -uo pipefail

payload=$(cat 2>/dev/null || true)
[ -z "$payload" ] && exit 0

# Need jq to read the edited path out of the payload. If absent, skip silently
# rather than blocking edits.
if ! command -v jq >/dev/null 2>&1; then
  exit 0
fi

file=$(printf '%s' "$payload" \
  | jq -r '.tool_response.filePath // .tool_input.file_path // empty' 2>/dev/null)
[ -z "$file" ] && exit 0

project="${CLAUDE_PROJECT_DIR:-$PWD}"
# Compute repo-relative path so glob matches work regardless of cwd.
case "$file" in
  /*) rel="${file#"$project"/}" ;;
  *)  rel="$file" ;;
esac

emit() {
  jq -cn --arg text "$1" \
    '{hookSpecificOutput: {hookEventName: "PostToolUse", additionalContext: $text}}'
}

# AGENTS.md edits never need a reminder about themselves — but they do get a
# size check. The file loads into every session and every subagent, so bytes
# here are paid on every turn; the contract stays short and the rationale lives
# in docs/design/. A reminder without a number did not hold (the file grew 5x
# in ten weeks after its last trim), hence the budget.
AGENTS_MD_BUDGET_BYTES=${AGENTS_MD_BUDGET_BYTES:-10000}
case "$rel" in
  AGENTS.md)
    size=$(wc -c < "$project/AGENTS.md" 2>/dev/null | tr -d ' ')
    if [ -n "$size" ] && [ "$size" -gt "$AGENTS_MD_BUDGET_BYTES" ]; then
      emit "[agents-md-check] AGENTS.md is $size bytes, over the $AGENTS_MD_BUDGET_BYTES-byte budget. Rules belong in .claude/rules/, rationale in docs/design/."
    fi
    exit 0
    ;;
esac

# Structural surfaces, each with the doc that describes it. Keep this list in
# sync with the "Keeping this current" section of AGENTS.md.
case "$rel" in
  rust-toolchain.toml|src-tauri/Cargo.toml|web-rs/Cargo.toml)
    doc=AGENTS.md; part="toolchain, MSRV, edition" ;;
  justfile)
    doc=AGENTS.md; part="canonical commands" ;;
  .github/workflows/*.yml|.github/workflows/*.yaml)
    doc=docs/design/ci.md; part="the CI gates" ;;
  src-tauri/tauri.conf.json|src-tauri/capabilities/*|web-rs/Trunk.toml)
    doc=.claude/rules/frontend.md; part="CSP, webview capability, Trunk" ;;
  src-tauri/build.rs)
    doc=.claude/rules/backend-core.md; part="the linker settings" ;;
  .claude/settings.json)
    doc=docs/architecture.md; part="supporting surfaces" ;;
  *) exit 0 ;;
esac

# Already modified in the working tree (staged or unstaged): the agent is on it.
cd "$project" 2>/dev/null || exit 0
[ -n "$(git status --porcelain -- "$doc" 2>/dev/null)" ] && exit 0

emit "[agents-md-check] $rel was edited. $doc describes it ($part) and is unchanged in the working tree."
exit 0
