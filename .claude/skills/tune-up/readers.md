# Tune-up: reading one area

You read ONE area and answer one question: of what is already built, what is not worth its upkeep?
You report and change nothing. Reading only: no build, no test run, no edits, no writes to GitHub.
`git`, `grep` and small scripts kept in the scratch folder your prompt names are fine. Start no
further agents. `AGENTS.md` is the repository's index.

Look for what is used and still not worth its size:

1. What would we not build again, or build at half the size?
2. What is done twice: two scripts, two tests of one fact, the same logic in `src-tauri` and
   `web-rs`? Read `docs/design/frontend.md` (WASM gating) and `ipc-contract.md` before proposing
   code for both crates.
3. Which test fails only when another one does?
4. What costs time on every run, CI push, query or render, and what number says so?
5. Which option, branch or document does nothing reach or nobody use?

In the scratch folder: `files-<area>.txt` has the area's largest files and the ones that grew most,
`ci-times.txt` the median seconds of each CI job and step, `clones.txt` repeated code if it was run.
Start from size and growth, and say what you left unread.

Before calling a thing unneeded, read its callers, the matching `.claude/rules/*.md`,
`docs/design/*.md`, `CHANGELOG.md`, and `git log -S` / `--follow` for why it exists. Many odd-looking
things carry a stated reason, and that ends the finding unless the reason is out of date. Send the 4
to 8 findings that save the most. Under about 40 lines or a few seconds is not worth a line, unless
it is a cost on every query, render or push.

Write `findings-<area>.json` in the scratch folder and check it with `python3 -m json.tool`:

```
{"findings": [{
  "id": "<area>-1",
  "what": "the change in one sentence: remove, merge, simplify or speed up",
  "where": ["path:line"],
  "today": "a number AND the command that printed it, run from the repo root",
  "after": "the number expected",
  "who_notices": "the person or the check that would miss it, after reading the callers",
  "risk": "what could break. For a test, the NAME of the other test that catches the same break, and why",
  "size": "S one file | M a few files in one area | L more than one area or both crates",
  "how": "the steps, so somebody else can build it without finding it again",
  "owner_decision": "the recorded rule or design decision it would change, or empty",
  "severity": 5}],
 "not_proven": ["a finding with an empty field, one line each"],
 "faults_seen": ["a fault seen in passing, path:line; do not go looking"],
 "read": "what you read, and what you left"}
```

`severity` is a whole number from 1 to 5, and 5 saves most. Reply in under 200 words: the count, and
a line for each of your three best.
