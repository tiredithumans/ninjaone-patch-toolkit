#!/usr/bin/env python3
"""Weigh each area of the repository: its lines, its test lines, and what both gained.

    weigh.py [SINCE]             since a commit or a date such as 2026-12-01 (default: 90 days ago)
    weigh.py --out DIR [SINCE]   also write DIR/files-<area>.txt: largest files, and the ones that grew most

Lines are counted by git in tracked source and Markdown. Rust unit tests inside a source file
count as source; only separate test files count as tests.
"""
import os, re, subprocess, sys

# First match wins, so a narrower area stands above the one that holds it.
AREAS = [
    ("tooling", r"scripts/|\.cargo/|\.githooks/|\.github/|\.claude/|justfile$|about|deny\.toml|rust-toolchain"
                r"|src-tauri/tests/(release|wait)_checks"),
    ("backend-actions", r"remediation/|src-tauri/src/(commands/)?actions(/|\.rs)|src-tauri/src/api/actions"
                        r"|src-tauri/src/commands/live_jobs|src-tauri/src/state/jobs"),
    ("backend-data", r"src-tauri/src/(rows|filter|history|changes|exploits|first_seen|report|export|csv_export"
                     r"|model|fixtures|commands/(patches|export))"),
    ("backend-core", r"src-tauri/"),
    ("web", r"web-rs/"),
    ("docs", r"docs/|[^/]+\.md$"),
]
SOURCE = re.compile(r"\.(rs|ps1|mjs|js|py|sh|md|html|css|yml|toml|hbs)$|(^|/)justfile$|\.githooks/")
GENERATED = re.compile(r"THIRD-PARTY|Cargo\.lock$|package-lock")
TEST = re.compile(r"(^|/)tests?/|(^|/)tests?\.rs$|\.Tests\.ps1$|\.test\.")


def git(*args):
    return subprocess.run(("git",) + args, capture_output=True, text=True, check=True).stdout.strip()


def area_of(path):
    if GENERATED.search(path) or not SOURCE.search(path):
        return None
    return next((name for name, where in AREAS if re.match(where, path)), "unplaced")


def lines_at(rev):
    """{path: lines} for every weighed file at a commit."""
    out = {}
    for row in git("grep", "-I", "-c", "", rev).splitlines():
        path, count = row[len(rev) + 1:].rsplit(":", 1)
        if area_of(path):
            out[path] = int(count)
    return out


def main(args):
    folder = None
    if args[:1] == ["--out"] and len(args) >= 2:
        folder, args = args[1], args[2:]
    if len(args) > 1 or any(a.startswith("-") for a in args):
        sys.exit(__doc__)
    os.chdir(git("rev-parse", "--show-toplevel"))
    since = args[0] if args else "90 days ago"
    if args and not re.fullmatch(r"\d{4}-\d\d-\d\d", since):
        base = git("rev-parse", "--verify", since + "^{commit}")
    else:
        base = git("rev-list", "-1", f"--before={since}", "HEAD")
    if not base:
        sys.exit("weigh: this clone's history does not reach that far")
    new, old = lines_at("HEAD"), lines_at(base)

    print(f"HEAD {git('rev-parse', '--short', 'HEAD')}, gained since {base[:7]} ({since})")
    print(f"{'area':16}{'source':>8}{'gained':>8}{'tests':>8}{'gained':>8}")
    for name in [n for n, _ in AREAS] + ["unplaced"]:
        mine = [p for p in new if area_of(p) == name]
        if name == "unplaced" and not mine:
            continue
        size, gain = [0, 0], [0, 0]  # source, then tests
        for p in mine:
            size[bool(TEST.search(p))] += new[p]
        for p in {p for p in {*new, *old} if area_of(p) == name}:
            gain[bool(TEST.search(p))] += new.get(p, 0) - old.get(p, 0)
        print(f"{name:16}{size[0]:8}{gain[0]:+8}{size[1]:8}{gain[1]:+8}")
        if name == "unplaced":
            print("  add to AREAS:", ", ".join(mine[:5]))
        if folder:
            def row(p):
                return f"{new[p]:6} {new[p] - old.get(p, 0):+6} {p}\n"
            with open(os.path.join(folder, f"files-{name}.txt"), "w") as f:
                f.write("largest (lines, gained)\n")
                f.writelines(map(row, sorted(mine, key=new.get, reverse=True)[:40]))
                f.write("grew most\n")
                f.writelines(map(row, sorted(mine, key=lambda p: old.get(p, 0) - new[p])[:20]))


if __name__ == "__main__":
    main(sys.argv[1:])
