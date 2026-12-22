#!/usr/bin/env bash
# Check that a release differs from the latest published one only in its
# dependencies, by content and not by commit title: a commit called "deps:" can
# still change what the app does. A dependency may also go back to an older
# version; that is not looked at.
#
#   scripts/deps-only.sh vX.Y.Z
#
# Exits 0 when everything that changed is a dependency version or cannot reach
# a user's machine, 1 with the reasons when not.
set -euo pipefail

REPO="tiredithumans/ninjaone-patch-toolkit"

tag="${1:-}"
[[ $# = 1 && "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
    { echo "usage: scripts/deps-only.sh vX.Y.Z" >&2; exit 2; }

# Asked and not taken as an argument. Compared with a draft that was never
# published, a release would pass without what that draft changed.
published=$(gh release view -R "$REPO" --json tagName --jq .tagName)
[ -n "$published" ] && [ "$published" != "$tag" ] ||
    { echo "the latest published release is ${published:-unknown}" >&2; exit 2; }

# The tags as GitHub has them. A local tag stays on its old commit when the
# tag is deleted and made again elsewhere, and then this would check one
# release while verify-draft.sh checks another. The process id and the empty
# refmap keep two checks in one clone apart.
refs="refs/deps-only/$$"
trap 'git update-ref -d "$refs/old"; git update-ref -d "$refs/new"' EXIT
git fetch --quiet --no-tags --refmap= origin \
    "+refs/tags/$published:$refs/old" "+refs/tags/$tag:$refs/new"
old=$(git rev-parse "$refs/old^{commit}")
new=$(git rev-parse "$refs/new^{commit}")

failed=0
bad() { echo "FAIL  $1"; failed=1; }

git merge-base --is-ancestor "$old" "$new" || bad "$published is not an ancestor of $tag"
# Installed copies only take a higher version.
[ "$(printf '%s\n' "$published" "$tag" | sort -V | tail -1)" = "$tag" ] ||
    bad "$tag is not newer than $published"

# $1: commit, $2: file. Prints what is left of the file without its versions.
# That has to be the same in both releases. A version is the only thing that may
# change, so nothing here looks for a dangerous line: there are too many ways to
# write one.
rest() {
    case "$2" in
        # Comments and blank lines go too: in TOML neither changes a build.
        */Cargo.toml) git show "$1:$2" | awk '
            /^[[:space:]]*(#|$)/ { next }
            /^\[/ { section = $0 }
            section == "[package]" { sub(/^(version|rust-version) = "[^"]*"/, "VERSION") }
            section ~ /^\[(.*\.)?((dev|build)-)?dependencies\]$/ {
                sub(/^[A-Za-z0-9_-]+ = "[^"]*"/, "& VERSION")
                sub(/ = "[^"]*" VERSION/, " = VERSION")
            }
            # Also in a table of its own, [dependencies.NAME], where any other
            # key could name a different crate.
            section ~ /dependencies/ { sub(/version = "[^"]*"/, "version = VERSION") }
            { print }
        ' ;;
        # The version of the app, by its place at the top level. The key and the
        # address of the updater are in this file.
        src-tauri/tauri.conf.json) git show "$1:$2" | sed -E \
            -e 's/^  "version": "[0-9]+\.[0-9]+\.[0-9]+",$/VERSION/' ;;
        # A comment in it names the version as well.
        rust-toolchain.toml) git show "$1:$2" | sed -E \
            -e '/^#/d' \
            -e 's/^channel = "[0-9]+\.[0-9]+\.[0-9]+"$/channel = VERSION/' ;;
        # It makes the published files. Comments stay in: inside a `run:` block a
        # line that starts with # can be part of a command. A new tauri-action or
        # `@tauri-apps/cli` is a change here on purpose: they write and sign the
        # installers, and their pins do not match these patterns.
        .github/workflows/release.yml) git show "$1:$2" | sed -E \
            -e 's/(uses: [A-Za-z0-9_./-]+)@[0-9a-f]{40} # v?[0-9][0-9.]*$/\1@PIN/' \
            -e 's/^( *toolchain: )[0-9]+\.[0-9]+\.[0-9]+$/\1VERSION/' ;;
        # The other workflows do not, but one with write access, or one that
        # starts when a release is published, could replace the files after they
        # were checked. They also name tools by version and checksum.
        .github/workflows/*) git show "$1:$2" | sed -E \
            -e 's/(uses: [A-Za-z0-9_./-]+)@[0-9a-f]{40} # [A-Za-z0-9.-]+$/\1@PIN/' \
            -e 's/[0-9]+\.[0-9]+\.[0-9]+/VERSION/g' \
            -e 's/[0-9a-f]{64}/CHECKSUM/g' ;;
    esac
}

# Each result goes into a variable first, because `set -e` does not see a
# command that fails inside an argument or inside `< <(...)`: a failed `git`
# would leave nothing to compare, and nothing to compare would pass.
same() {
    local before after
    if ! git cat-file -e "$old:$1" || ! git cat-file -e "$new:$1"; then
        bad "$1 was added or removed"
        return
    fi 2> /dev/null
    before=$(rest "$old" "$1")
    after=$(rest "$new" "$1")
    [ "$before" = "$after" ] && return
    bad "$1 changed in more than its versions:"
    diff <(echo "$before") <(echo "$after") || true
}

# `diff-tree`, because `diff` follows the git settings of the machine.
files=$(git diff-tree -r --name-only --no-renames --ignore-submodules=none "$old" "$new")
while IFS= read -r file; do
    case "$file" in
        '') ;;
        src-tauri/Cargo.toml | web-rs/Cargo.toml | src-tauri/tauri.conf.json) same "$file" ;;
        rust-toolchain.toml | .github/workflows/*) same "$file" ;;
        src-tauri/Cargo.lock | web-rs/Cargo.lock) ;;
        # The screenshot tool. It runs in jobs that cannot write to a release.
        scripts/package.json | scripts/package-lock.json) ;;
        # The app, and what decides whether a release is safe: whoever changes
        # either reads the release. A text file here can be part of the app.
        src-tauri/* | web-rs/* | scripts/* | .github/actions/*) bad "$file changed" ;;
        # Not part of the app. THIRD-PARTY-LICENSES.md is in every installer and
        # passes on purpose: release.yml makes it again from the lockfiles and
        # stops when the committed one differs.
        *.md | docs/* | .gitignore | .github/* | .claude/*) ;;
        # Among these are the licences, the scripts in remediation/, the justfile
        # and deny.toml. A new `ignore` in .cargo/audit.toml is one too.
        *) bad "$file changed" ;;
    esac
done <<< "$files"

# A pin that moves while its version stays the same is no update.
pins() { git grep -hoE 'uses: [^ ]+@[0-9a-f]{40} # .+' "$1" -- ":(top).github/workflows"; }
before=$(pins "$old")
after=$(pins "$new")
moved=$(sort -u <<< "$before"$'\n'"$after" | awk '
    NF { split($2, pin, "@"); name = pin[1] " " $4 }
    NF && name in commit && commit[name] != pin[2] { print name }
    NF { commit[name] = pin[2] }
')
[ -z "$moved" ] || bad "another commit under the same version: ${moved//$'\n'/, }"

# A dependency from anywhere but crates.io is not a version bump.
for lock in src-tauri/Cargo.lock web-rs/Cargo.lock; do
    sources=$(git show "$new:$lock" | sed -n '/^source/p' | sort -u)
    [ "$sources" = 'source = "registry+https://github.com/rust-lang/crates.io-index"' ] ||
        bad "$lock takes crates from: $sources"
done

# No test installs an update, and an app that can no longer do it cannot be
# repaired by a later release. So a person reads a release with another updater.
updater() {
    git show "$1:src-tauri/Cargo.lock" |
        sed -n '/^name = "tauri-plugin-updater"$/{n;s/^version = "\(.*\)"$/\1/p;}'
}
before=$(updater "$old")
after=$(updater "$new")
[ -n "$before" ] && [ "$before" = "$after" ] ||
    bad "tauri-plugin-updater went from ${before:-none} to ${after:-none}, and no test covers how it installs an update"

if [ "$failed" = 0 ]; then result=OK; else result=FAILED; fi
echo "deps-only $result: $published (${old:0:9}) to $tag (${new:0:9})"
exit "$failed"
