#!/usr/bin/env bash
# Self-test for the hooks in this directory. Pipes fixed Claude Code payloads
# through each hook and asserts on what it prints, so a hook that drifts from the
# code it inspects (the way the parity check did when the `ipc!` macro replaced
# the quoted invoke strings) fails here instead of nagging every session.
#
#   .claude/hooks/test.sh          # run from anywhere inside the repo
#
# Exit 1 if any assertion failed. No dependencies beyond what the hooks
# themselves need (bash, jq, python3, git).

set -uo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
project=$(cd "$here/../.." && pwd)
export CLAUDE_PROJECT_DIR="$project"

fail=0
pass=0

# run_hook <hook> <payload-json> → what Claude is shown in $out, exit code in $code.
# Claude Code shows Claude a hook's stderr only on exit 2, and on exit 0 only the
# `additionalContext` of the JSON on stdout. Asserting on raw stderr is how three
# reminder hooks passed here for months while Claude never saw one, so a hook that
# exits 0 with something on stderr fails.
run_hook() {
  local err
  err=$(mktemp)
  out=$(printf '%s' "$2" | "$here/$1" 2>"$err")
  code=$?
  if [ "$code" -eq 2 ]; then
    out=$(cat "$err")
  else
    if [ -s "$err" ]; then
      printf 'FAIL %s: exit %s with stderr Claude never sees:\n%s\n' "$1" "$code" "$(cat "$err")"
      fail=$((fail + 1))
    fi
    [ -n "$out" ] && out=$(jq -r '.hookSpecificOutput.additionalContext // empty' <<<"$out")
  fi
  rm -f "$err"
}

expect_silent() { # <label>
  if [ -n "$out" ]; then
    printf 'FAIL %s: expected no output, got:\n%s\n' "$1" "$out"; fail=$((fail + 1))
  else
    pass=$((pass + 1))
  fi
}

expect_contains() { # <label> <needle>
  if grep -qF -- "$2" <<<"$out"; then
    pass=$((pass + 1))
  else
    printf 'FAIL %s: expected output containing %s, got:\n%s\n' "$1" "$2" "$out"; fail=$((fail + 1))
  fi
}

expect_code() { # <label> <code>
  if [ "$code" -eq "$2" ]; then
    pass=$((pass + 1))
  else
    printf 'FAIL %s: expected exit %s, got %s (output: %s)\n' "$1" "$2" "$code" "$out"; fail=$((fail + 1))
  fi
}

edit_payload() { # <repo-relative path>
  printf '{"tool_input":{"file_path":"%s/%s"},"tool_response":{"filePath":"%s/%s"}}' \
    "$project" "$1" "$project" "$1"
}

bash_payload() { # <command>
  python3 -c 'import json,sys; print(json.dumps({"tool_input":{"command":sys.argv[1]}}))' "$1"
}

# --- command-parity-check ----------------------------------------------------
# On the real tree every declared command has an ipc! wrapper, so an edit inside
# the command chain must be silent. This is the assertion that was false for
# months: the hook looked for `"name"` literals the macro no longer emits.
run_hook command-parity-check.sh "$(edit_payload src-tauri/src/commands/patches.rs)"
expect_silent "parity: clean tree is silent"

run_hook command-parity-check.sh "$(edit_payload web-rs/src/app/tables.rs)"
expect_silent "parity: unrelated file is silent"

# A command with no wrapper must be named. Simulate by pointing the hook at a
# scratch copy of the tree with one wrapper removed.
tmp=$(mktemp -d)
mkdir -p "$tmp/src-tauri/src" "$tmp/web-rs/src"
cp -R "$project/src-tauri/src/commands" "$tmp/src-tauri/src/commands"
cp "$project/src-tauri/src/lib.rs" "$tmp/src-tauri/src/lib.rs"
grep -v 'list_node_classes' "$project/web-rs/src/api.rs" > "$tmp/web-rs/src/api.rs"
CLAUDE_PROJECT_DIR="$tmp" run_hook command-parity-check.sh \
  "$(printf '{"tool_input":{"file_path":"%s/src-tauri/src/lib.rs"}}' "$tmp")"
# The hook backquotes the command name; build the needle so the backticks stay
# literal without shellcheck reading them as a command substitution.
bt='\140'
expect_contains "parity: missing wrapper is reported" \
  "$(printf "%blist_node_classes%b has no ipc! wrapper" "$bt" "$bt")"
rm -rf "$tmp"

# A command declared in a nested module (commands/<domain>/<file>.rs) counts as
# declared, and an edit there triggers the check. The top-level-only glob missed
# both: the fn read as "registered but never declared".
tmp=$(mktemp -d)
mkdir -p "$tmp/src-tauri/src" "$tmp/web-rs/src"
cp -R "$project/src-tauri/src/commands" "$tmp/src-tauri/src/commands"
mkdir -p "$tmp/src-tauri/src/commands/nested"
printf '#[tauri::command]\npub fn nested_probe() {}\n' > "$tmp/src-tauri/src/commands/nested/probe.rs"
sed 's/generate_handler!\[/generate_handler![\n            commands::nested::nested_probe,/' \
  "$project/src-tauri/src/lib.rs" > "$tmp/src-tauri/src/lib.rs"
cp "$project/web-rs/src/api.rs" "$tmp/web-rs/src/api.rs"
CLAUDE_PROJECT_DIR="$tmp" run_hook command-parity-check.sh \
  "$(printf '{"tool_input":{"file_path":"%s/src-tauri/src/commands/nested/probe.rs"}}' "$tmp")"
expect_contains "parity: nested-module command is declared and fires" \
  "$(printf "%bnested_probe%b has no ipc! wrapper" "$bt" "$bt")"
if grep -qF "no #[tauri::command] fn with that name" <<<"$out"; then
  printf 'FAIL parity: nested-module command read as undeclared:\n%s\n' "$out"; fail=$((fail + 1))
else
  pass=$((pass + 1))
fi
rm -rf "$tmp"

# --- agents-md-staleness-check -----------------------------------------------
run_hook agents-md-staleness-check.sh "$(edit_payload src-tauri/src/rows/mod.rs)"
expect_silent "agents-md: source edit is silent"

if [ -n "$(git -C "$project" status --porcelain -- AGENTS.md)" ]; then
  echo "skip agents-md: AGENTS.md is modified in the working tree, structural reminder suppressed"
else
  run_hook agents-md-staleness-check.sh "$(edit_payload justfile)"
  expect_contains "agents-md: structural edit reminds" 'AGENTS.md describes it'
fi

if [ -n "$(git -C "$project" status --porcelain -- docs/design/ci.md)" ]; then
  echo "skip agents-md: docs/design/ci.md is modified in the working tree, reminder suppressed"
else
  run_hook agents-md-staleness-check.sh "$(edit_payload .github/workflows/ci.yml)"
  expect_contains "agents-md: a workflow edit names its own doc" 'docs/design/ci.md describes it'
fi

AGENTS_MD_BUDGET_BYTES=1 run_hook agents-md-staleness-check.sh "$(edit_payload AGENTS.md)"
expect_contains "agents-md: over-budget warns" 'over the 1-byte budget'

run_hook agents-md-staleness-check.sh "$(edit_payload AGENTS.md)"
expect_silent "agents-md: within budget is silent"

# --- docs-staleness-check ----------------------------------------------------
run_hook docs-staleness-check.sh "$(edit_payload src-tauri/src/commands/patches.rs)"
expect_silent "docs: internal source edit is silent"

if [ -n "$(git -C "$project" status --porcelain -- README.md)" ]; then
  echo "skip docs: README.md is modified in the working tree, reminder suppressed"
else
  run_hook docs-staleness-check.sh "$(edit_payload src-tauri/tauri.conf.json)"
  expect_contains "docs: packaging edit reminds" 'Build & verify'
fi

# --- conventional-commit-validator -------------------------------------------
run_hook conventional-commit-validator.sh "$(bash_payload 'ls -la')"
expect_code "validator: non-commit passes" 0

run_hook conventional-commit-validator.sh "$(bash_payload 'git commit -m "fix(web): keep Tab inside the dialog"')"
expect_code "validator: conventional subject passes" 0

run_hook conventional-commit-validator.sh "$(bash_payload 'git commit -m "Fixed the dialog"')"
expect_code "validator: bad subject is blocked" 2
expect_contains "validator: bad subject names the rule" 'Conventional Commits'

# git's global options before `commit`, and a subject attached to -m.
for cmd in \
  'git -C . commit -m "Bad subject"' \
  'git -c user.name=x commit -m "Bad subject"' \
  'git --no-pager -C src-tauri commit -am "Bad subject"' \
  'git commit -m"Bad subject"' \
  'git commit -am"Bad subject"' \
  'cd web-rs && git -C .. commit --message="Bad subject"'; do
  run_hook conventional-commit-validator.sh "$(bash_payload "$cmd")"
  expect_code "validator: blocks: $cmd" 2
done
for cmd in \
  'git -C . commit -m "fix(web): keep Tab inside the dialog"' \
  'git -c commit.gpgsign=false commit -m"docs: note the flag"' \
  'git log --grep commit -n 1' \
  'git -C . status && echo commit'; do
  run_hook conventional-commit-validator.sh "$(bash_payload "$cmd")"
  expect_code "validator: passes: $cmd" 0
done

heredoc=$(cat <<'MSG'
git commit -m "$(cat <<'EOF'
docs: explain the "why" in design notes

Body with a "quoted" word.
EOF
)"
MSG
)
run_hook conventional-commit-validator.sh "$(bash_payload "$heredoc")"
expect_code "validator: heredoc form with quotes passes" 0

heredoc_bad=$(cat <<'MSG'
git -C . commit -m "$(cat <<'EOF'
Fixed the "dialog"

Body.
EOF
)"
MSG
)
run_hook conventional-commit-validator.sh "$(bash_payload "$heredoc_bad")"
expect_code "validator: heredoc after a global option is checked" 2

# --- secrets-scanner ---------------------------------------------------------
# Run in a throwaway repo: the scanner reads the working tree's changed files.
scan_dir=$(mktemp -d)
trap 'rm -rf "$scan_dir"' EXIT
git -C "$scan_dir" init -q
scan() { # → stderr in $out, exit code in $code
  out=$(CLAUDE_PROJECT_DIR="$scan_dir" SCAN_MODE="${1:-warn}" SCAN_NO_GITLEAKS=1 \
    "$here/secrets-scanner.sh" 2>&1 >/dev/null </dev/null)
  code=$?
}
printf 'nothing to see\n' > "$scan_dir/clean.txt"
scan
expect_silent "secrets: a clean file says nothing"
printf 'untrusted comment: minisign public key: 424FBE63E42A5A7D\n' > "$scan_dir/pub.txt"
printf 'dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDQyNEZCRTYzRTQyQTVBN0QK\n' >> "$scan_dir/pub.txt"
scan
expect_silent "secrets: the updater's public key is not flagged"
printf 'dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5CnRlc3Q=\n' > "$scan_dir/updater.key"
scan
expect_contains "secrets: the updater's signing key is flagged" "updater.key:1:<redacted>"
scan block
expect_code "secrets: block mode refuses it" 2
rm -f "$scan_dir/updater.key"

# With gitleaks installed the scan reads commits, and has to read the uncommitted
# files as well. The token is assembled here so this file holds no match itself.
if command -v gitleaks >/dev/null 2>&1; then
  git -C "$scan_dir" -c user.name=t -c user.email=t@example.invalid \
    commit -q --allow-empty -m "chore: init"
  printf 'token = "ghp_%s"\n' 'aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1dE3fG5' > "$scan_dir/token.txt"
  out=$(CLAUDE_PROJECT_DIR="$scan_dir" SCAN_MODE=block "$here/secrets-scanner.sh" 2>&1 >/dev/null </dev/null)
  code=$?
  expect_code "secrets: gitleaks sees an uncommitted secret" 2
  expect_contains "secrets: gitleaks names the file" "token.txt"
  rm -f "$scan_dir/token.txt"
else
  echo "skip secrets: gitleaks is not installed"
fi

# --- .githooks/commit-msg ----------------------------------------------------
msg_file="$scan_dir/COMMIT_EDITMSG"
for subject in 'fix(actions): stop a rejected batch reading as sent' 'Merge branch main' 'deps: bump x'; do
  printf '%s\n\n# comment\n' "$subject" > "$msg_file"
  out=$("$project/.githooks/commit-msg" "$msg_file" 2>&1); code=$?
  expect_code "commit-msg: passes: $subject" 0
done
for subject in 'Fixed the dialog' 'fix: ' 'feature(web): x'; do
  printf '%s\n' "$subject" > "$msg_file"
  out=$("$project/.githooks/commit-msg" "$msg_file" 2>&1); code=$?
  expect_code "commit-msg: refuses: $subject" 1
done

printf '%d passed, %d failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
