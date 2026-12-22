#!/usr/bin/env bash
# Check that a release holds exactly what its tag built, and that installed
# copies will accept it as an update, before it is published.
#
#   scripts/verify-draft.sh vX.Y.Z
#
# Works on a draft and on a published release, so it can be tried on any tag.
# It downloads every file and changes nothing. The downloaded installers are
# never run.
#
# Every check reports, then the script exits 1 if any failed.
set -euo pipefail

# Either of these makes `gh` colour the JSON it writes to a file.
unset CLICOLOR_FORCE GH_FORCE_TTY

REPO="tiredithumans/ninjaone-patch-toolkit"
WORKFLOW=".github/workflows/release.yml"
CONF="src-tauri/tauri.conf.json"

tag="${1:-}"
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
    { echo "usage: scripts/verify-draft.sh vX.Y.Z" >&2; exit 2; }
version="${tag#v}"

# The `openssl` that comes with macOS cannot check an Ed25519 signature.
[[ "$(openssl version)" =~ ^OpenSSL\ ([3-9]|[1-9][0-9])\. ]] ||
    { echo "needs OpenSSL 3 or newer: $(command -v openssl) is $(openssl version)" >&2; exit 2; }

# The process id and the empty refmap keep two checks in one clone apart.
refs="refs/verify-draft/$$"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"; git update-ref -d "$refs/main"; git update-ref -d "$refs/tag"
    git update-ref -d "$refs/published"' EXIT
failed=0
ok() { echo "ok    $1"; }
bad() { echo "FAIL  $1"; failed=1; }

[ "$(git rev-parse --is-shallow-repository)" = false ] ||
    { echo "needs a full clone: a shallow one cannot tell what is on main" >&2; exit 2; }

# What installed copies are, so its key is the one they trust.
published=$(gh release view -R "$REPO" --json tagName --jq .tagName)

# The tags and the branch as GitHub has them, by their full names: a local tag
# could be on another commit, and a tag called `main` would win over the branch.
git fetch --quiet --no-tags --refmap= origin "+refs/heads/main:$refs/main" \
    "+refs/tags/$tag:$refs/tag" "+refs/tags/$published:$refs/published"
commit=$(git rev-parse "$refs/tag^{commit}")
main=$(git rev-parse "$refs/main")
if git merge-base --is-ancestor "$commit" "$main"; then
    ok "$tag is commit ${commit:0:9}, which is on main"
else
    bad "$tag is commit ${commit:0:9}, which is not on main"
fi

versions=$(
    git show "$commit:$CONF" | jq -r .version
    for crate in src-tauri web-rs; do
        git show "$commit:$crate/Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1
    done
)
if [ "$versions" = "$version"$'\n'"$version"$'\n'"$version" ]; then
    ok "all three manifests say $version"
else
    bad "the manifests say ${versions//$'\n'/, }"
fi

# GitHub allows a draft and a published release on one tag, and `gh` then shows
# only one of them.
releases=$(gh api --paginate "repos/$REPO/releases?per_page=100" \
    --jq ".[] | select(.tag_name == \"$tag\") | if .draft then \"draft\" else \"published\" end")
case "$releases" in
    draft | published) ok "one release has this tag: $releases" ;;
    *) bad "releases with this tag: ${releases//$'\n'/, }" ;;
esac

gh release view "$tag" -R "$REPO" --json name,body,isPrerelease,assets > "$tmp/release.json"
if [ "$(jq -r '"\(.name) \(.isPrerelease)"' "$tmp/release.json")" = "$tag false" ]; then
    ok "titled $tag, not a pre-release"
else
    bad "title and pre-release flag: $(jq -r '"\(.name) \(.isPrerelease)"' "$tmp/release.json")"
fi

# The notes are the changelog section, cut out by the script release.yml uses.
git show "$commit:CHANGELOG.md" > "$tmp/CHANGELOG.md"
"$(dirname "$0")/changelog-notes.sh" "$version" "$tmp/CHANGELOG.md" > "$tmp/changelog"
jq -r .body "$tmp/release.json" | tr -d '\r' > "$tmp/notes"
if ! grep -q '[^[:space:]]' "$tmp/changelog"; then
    bad "CHANGELOG.md has no text for $version"
elif diff -B "$tmp/changelog" "$tmp/notes" > "$tmp/notes.diff"; then
    ok "the notes are the changelog section"
else
    bad "the notes differ from the changelog section:"
    cat "$tmp/notes.diff"
fi

# The files an installed copy can update to, each with a signature beside it,
# and the names latest.json lists it under. A copy looks for the name of its own
# installer first (linux-x86_64-deb), then for the short one.
app="NinjaOne.Patch.Toolkit"
cat > "$tmp/updates" <<END
${app}_${version}_amd64.AppImage linux-x86_64 linux-x86_64-appimage
${app}_${version}_amd64.deb linux-x86_64-deb
${app}-${version}-1.x86_64.rpm linux-x86_64-rpm
${app}_${version}_x64_en-US.msi windows-x86_64 windows-x86_64-msi
${app}_${version}_x64-setup.exe windows-x86_64-nsis
${app}_${version}_aarch64.app.tar.gz darwin-aarch64 darwin-aarch64-app
END
# The .dmg is for a first install by hand, so it has no signature.
{
    awk '{ print $1; print $1 ".sig" }' "$tmp/updates"
    echo "${app}_${version}_aarch64.dmg"
    echo latest.json
} | sort > "$tmp/expected"
jq -r '.assets[].name' "$tmp/release.json" | sort > "$tmp/actual"
if diff "$tmp/expected" "$tmp/actual" > "$tmp/assets.diff"; then
    ok "$(wc -l < "$tmp/expected" | tr -d ' ') files, nothing else"
else
    bad "files, < is expected and > is there:"
    cat "$tmp/assets.diff"
fi

mkdir "$tmp/files"
gh release download "$tag" -R "$REPO" --dir "$tmp/files"

# What an installed copy checks before it takes an update, with the key of the
# published release: the one in this tag may be new. A .sig file is base64 around
# four lines: a comment, the signature of the file's BLAKE2 hash, a second comment
# that holds the version, and a signature of the first signature together with
# that comment. The key and the first signature have 10 bytes in front of them
# that name the kind and the key.
git show "$refs/published:$CONF" | jq -r .plugins.updater.pubkey |
    base64 -d | sed -n 2p | base64 -d > "$tmp/key"
# An Ed25519 public key as OpenSSL reads it: a fixed start and the 32 bytes.
{ printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; tail -c 32 "$tmp/key"; } > "$tmp/key.der"
signed() { # $1: what was signed, $2: the 64-byte signature
    openssl pkeyutl -verify -pubin -keyform DER -inkey "$tmp/key.der" \
        -rawin -in "$1" -sigfile "$2" > /dev/null 2>&1
}
# One chain, because `set -e` is off inside an `if`.
accepted() { # $1: file name
    base64 -d < "$tmp/files/$1.sig" > "$tmp/sig" &&
        sed -n 2p "$tmp/sig" | base64 -d | tail -c +11 > "$tmp/first" &&
        sed -n 4p "$tmp/sig" | base64 -d > "$tmp/second" &&
        sed -n '3s/^trusted comment: //p' "$tmp/sig" | tr -d '\n' > "$tmp/comment" &&
        cat "$tmp/first" "$tmp/comment" > "$tmp/both" &&
        openssl dgst -blake2b512 -binary "$tmp/files/$1" > "$tmp/hash" &&
        signed "$tmp/hash" "$tmp/first" &&
        signed "$tmp/both" "$tmp/second" &&
        [[ "$(cat "$tmp/comment")" == *$'\t'"version:$version" ]]
}
platforms='{}'
while read -r file names; do
    if accepted "$file"; then
        ok "installed copies accept $file"
    else
        bad "installed copies would refuse $file: not signed as $version with the key in $published"
    fi
    for name in $names; do
        platforms=$(jq --arg name "$name" --arg signature "$(cat "$tmp/files/$file.sig")" \
            --arg url "$(jq -r --arg file "$file" '.assets[] | select(.name == $file).apiUrl' "$tmp/release.json")" \
            '.[$name] = { signature: $signature, url: $url }' <<< "$platforms")
    done
done < "$tmp/updates"

# latest.json is what every installed copy reads, and that key does not sign it.
# All of it but the date follows from the version, the notes and the files. It has
# a \r on every line of the notes when the Windows build was the last to write it.
jq -nS --arg version "$version" --arg notes "$(cat "$tmp/changelog")" --argjson platforms "$platforms" \
    '{ version: $version, notes: $notes, platforms: $platforms }' > "$tmp/latest"
if jq -S 'del(.pub_date) | .notes |= gsub("\r"; "")' "$tmp/files/latest.json" |
    diff "$tmp/latest" - > "$tmp/latest.diff"; then
    ok "latest.json offers $version with these files, signatures and notes"
else
    bad "latest.json, < is expected and > is there:"
    cut -c 1-200 "$tmp/latest.diff"
fi

# The attestation is the one proof that does not come from the release page: it
# is signed by the workflow run. For the .dmg, the .sig files and latest.json it
# is the only one. `gh` prints nothing without a terminal, so only the exit code
# counts.
attested=0
for file in "$tmp"/files/*; do
    name=$(basename "$file")
    if gh attestation verify "$file" --repo "$REPO" \
        --signer-workflow "$REPO/$WORKFLOW" --deny-self-hosted-runners \
        --source-ref "refs/tags/$tag" --source-digest "$commit" > "$tmp/attest" 2>&1; then
        attested=$((attested + 1))
    else
        bad "attestation of $name: $(tail -1 "$tmp/attest")"
    fi
done
if [ "$attested" = "$(wc -l < "$tmp/expected" | tr -d ' ')" ]; then
    ok "all $attested files were built by $WORKFLOW from that commit"
else
    bad "$attested files have a valid attestation"
fi

# Last, so that a build which started during the checks is seen. A tag that was
# made twice has two push runs, and the slower one would replace the files.
runs=$(gh run list -R "$REPO" --workflow release.yml --branch "$tag" --limit 100 \
    --json databaseId,event,status,conclusion,headSha \
    --jq '.[] | "\(.event) \(.databaseId) \(.status) \(.conclusion) \(.headSha)"')
run=$(awk '$1 == "push" { print; exit }' <<< "$runs")
if [[ "$run" == *" completed success $commit" ]]; then
    ok "build run $(cut -d ' ' -f 2 <<< "$run") succeeded on that commit"
else
    bad "build run: ${run:-none found}"
fi
going=$(awk 'NF && $3 != "completed" { print $2 }' <<< "$runs")
if [ -z "$going" ]; then
    ok "no other build is going for this tag"
else
    bad "still building for this tag: run ${going//$'\n'/, }"
fi

if [ "$failed" = 0 ]; then echo "verify-draft OK: $tag"; else echo "verify-draft FAILED: $tag"; fi
exit "$failed"
