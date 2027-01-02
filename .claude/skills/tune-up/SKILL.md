---
name: tune-up
description: Review what is already built for what is not worth its upkeep, and report it ranked, changing nothing. Use when the user asks for a tune-up, a general improvement review, or what to simplify, slim down, speed up or drop. Not for bugs in one diff (review) or dependency upkeep (maintain).
argument-hint: "[area …]"
---

# Tune-up — weigh → read → refute → report

Ask of what is already built: is it worth its upkeep? Look for the same thing done twice, a
mechanism bigger than its problem, a test another test already covers, seconds paid on every run.
This skill **reports and changes nothing**. Building starts only after the user picks.

It starts a reader agent per area and then checkers, so it costs many tokens. Say so first if the
user did not ask for it by name.

## 1. Weigh, then choose what to read

```sh
T=$(mktemp -d)
python3 .claude/skills/tune-up/weigh.py --out "$T" [SINCE]     # a date or a commit; 90 days if left out
python3 .claude/skills/tune-up/ci-times.py > "$T/ci-times.txt"  # median seconds per CI job and step; needs gh
```

`SINCE` is the commit the last run read, which its report names. First run or none known: read all
six areas. Later: the one or two that gained most or got slower. An area the user names comes first.
Say which areas you left out, with their numbers. Anything "unplaced" goes in `AREAS`.

For repeated code, run a clone finder into `$T/clones.txt` if one is at hand (`npx jscpd`). They
are weak on Rust, so the readers look too.

## 2. Read

One read-only agent per area, all started in one message. Each prompt is the path of `readers.md`
beside this file, the area and `$T`. A finding with an empty field goes under "Not proven", a fault
seen in passing under "Faults seen".

## 3. Check once

Give fresh agents **about five findings each**, every finding once, with the path of `checkers.md`.
Drop what falls and cut what got smaller. One round.

Earlier declines are in the user's ledger, `~/.claude/skills/wavelet-analysis/cache/*ninjaone-patch-toolkit.remediations.json`,
on their own machine. If it can be read, save its `declined` rows as `$T/declined.txt` for the
checkers. If not, say so in the report. A finding declined before goes under "Declined before" with
the old reason, and joins the list only when something changed since.

## 4. Report

Write the whole list to a file **outside git**: the commit read, the ranked findings, "Do not do"
with reasons, "Declined before", "Not proven", "Faults seen". The message holds the top seven at
most, in plain words: what to do, what it saves (today → after), risk, size. Rank by what is saved
for good against risk and size. Mark one that changes a recorded rule or design decision as needing
the user's yes. End by asking for the numbers they want.

This repository is public. Anything private a reader notices goes to the user, never in a commit.

## 5. After the answer

- **Picked:** each is its own branch and PR, by the `feature` skill's rules. Combine two only when
  one is built on the other.
- **A test goes only after you break the code it covers and see the other named test fail.** Put
  the breaks and the failing tests in the PR. First move over any input or assertion that only the
  removed test had.
- **Declined:** add it to the ledger the same turn with the user's reason.
- **No answer on an item:** it stays open in the report. It is not a decline.
