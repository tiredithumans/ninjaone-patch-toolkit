#!/usr/bin/env bash
# Waits for the checks of a pull request and says whether it may be merged:
#
#   scripts/wait-checks.sh <pr>            every check but a Mac that never came
#   scripts/wait-checks.sh <pr> --macos    macOS too: for a release
#
# GitHub blocks a merge only on the required checks, so a red Pester run or
# script lint has to be seen here. The macOS job is the other way round: GitHub
# is short of Macs, and a job that gets none is cancelled after about 15 minutes
# (docs/design/ci.md). One that has started is waited for, and a failure counts.
#
# Exit 0: merge. Exit 1: a check failed or never appeared, and is named. Exit 2,
# only with --macos: everything else is green and GitHub had no Mac three times.
set -euo pipefail

export GATE="Backend (src-tauri)"
export MACOS="Backend on macOS (not required)"

pr=${1:?usage: wait-checks.sh <pr> [--macos]}
case "${2:-}" in
    '') release=false ;;
    --macos) release=true ;;
    *) echo "unknown option: $2" >&2; exit 1 ;;
esac

ask() { jq -r "$1" <<< "$checks"; }
# Says a thing once, not every round.
waiting() {
    misses=0
    [ "$1" = "$said" ] || echo "$1"
    said=$1
}
# Something is not there yet, or GitHub did not answer: 15 rounds, then no more.
miss() {
    misses=$((misses + 1))
    [ "$misses" -lt 15 ] && return
    echo "gave up after 5 minutes: $1" >&2
    exit 1
}

said=""
misses=0
tries=1 # how many times the macOS job was started
seen="" # the cancelled try that was started again
errors=$(mktemp)
trap 'rm -f "$errors"' EXIT

# 20 seconds a round: up to 90 minutes, enough for three tries.
for ((round = 0; round < 270; round++)); do
    [ "$round" -eq 0 ] || sleep 20

    # Its errors go to a file, because it prints advice there as well.
    if ! checks=$(gh pr checks "$pr" --json name,bucket,state,link 2> "$errors"); then
        miss "$(cat "$errors")"
        continue
    fi
    pending=$(ask '[.[] | select(.name != env.MACOS and .bucket == "pending") | .name] | join(", ")')
    if [ -n "$pending" ]; then
        waiting "waiting for: $pending"
        continue
    fi
    # GitHub lists a job only once the one it needs is done. This one is the last.
    if [ -z "$(ask '.[] | select(.name == env.GATE) | .name')" ]; then
        miss "there is no \"$GATE\" check"
        continue
    fi

    failed=$(ask '.[] | select(.name != env.MACOS and (.bucket == "fail" or .bucket == "cancel")) | "\(.state) \(.name) \(.link)"')
    if [ -n "$failed" ]; then
        echo "$failed" >&2
        exit 1
    fi

    IFS=$'\t' read -r bucket state link < <(ask '(map(select(.name == env.MACOS))[0] // {bucket: "absent", state: "-", link: "-"}) | [.bucket, .state, .link] | @tsv')
    case "$bucket" in
        pass)
            echo "every check passed, macOS passed"
            exit 0 ;;
        fail)
            echo "$state $MACOS $link" >&2
            exit 1 ;;
        pending)
            if [ "$state" = IN_PROGRESS ] || $release; then
                waiting "waiting for: $MACOS ($state)"
                continue
            fi ;;
    esac
    if [ "$bucket" = cancel ]; then
        [ "$link" != "$seen" ] || continue
        if ! notes=$(gh api "repos/{owner}/{repo}/check-runs/${link##*/}/annotations"); then
            miss "could not read why $MACOS was cancelled: $link"
            continue
        fi
        # A job that hangs until its time is up is cancelled as well.
        if ! jq -e 'any(.[]; .message // "" | contains("not acquired by Runner"))' <<< "$notes" > /dev/null; then
            echo "$MACOS was cancelled, and not for want of a Mac: $link" >&2
            exit 1
        fi
    elif $release; then
        echo "$MACOS did not run ($state)" >&2
        exit 1
    fi
    if ! $release; then
        echo "every other check passed, without a macOS result ($state)"
        exit 0
    fi

    if [ "$tries" -eq 3 ]; then
        echo "every other check passed, but GitHub had no Mac in 3 tries: $link" >&2
        exit 2
    fi
    run=${link#*/runs/}
    # Refused while the run is still finishing. The next round asks again.
    if ! gh run rerun "${run%%/*}" --failed; then
        miss "could not start $MACOS again: $link"
        continue
    fi
    tries=$((tries + 1))
    seen=$link
    waiting "no Mac: try $tries of 3"
done
echo "no answer after 90 minutes: $said" >&2
exit 1
