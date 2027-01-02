# Tune-up: refuting the findings

You are the one check each of your findings gets. Try to refute it: run the command for today's
number, read the callers, look for the rule, design doc, test, skill, script or workflow that needs
the thing. Reading only, as `readers.md` beside this says.

Search each finding's nouns, since a decision may already be recorded: `git log --all -i --grep`,
`git log -S`, `CHANGELOG.md`, `docs/`, `.claude/`, code comments, and `declined.txt` in the scratch
folder when it exists.

For a finding that removes a test, read the test it names as cover line by line, and name the break
that only the removed one would catch. These claims are wrong more often than any other kind.

Write the verdicts to the file your prompt names:

```
[{"id": "...", "verdict": "stands | falls | smaller",
  "why": "one or two sentences with the evidence, path:line",
  "number": "today's number as you got it",
  "trap": "what the builder must know that the finding does not say, or empty",
  "asks_owner": "why this needs the owner's yes, or empty"}]
```

`smaller` says which part stands. The owner's yes is needed for what undoes a recorded decision,
removes or visibly changes something people use, or drops a test with no other that catches the same
break. Reply in under 150 words: what fell, and what got smaller.
