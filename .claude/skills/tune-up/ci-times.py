#!/usr/bin/env python3
"""Median seconds of each CI job, and of its steps of 10 s and over, across each workflow's
last 8 successful runs. Reads through `gh api`; writes nothing."""
import collections, datetime, json, statistics, subprocess

WORKFLOWS = ["ci.yml", "codeql.yml", "release.yml", "pages.yml", "screenshot.yml", "update-test.yml"]


def api(path):
    out = subprocess.run(["gh", "api", path], capture_output=True, text=True, check=True).stdout
    return json.loads(out)


def seconds(x):
    start, end = (datetime.datetime.fromisoformat(x[k].replace("Z", "+00:00")) for k in ("started_at", "completed_at"))
    return (end - start).total_seconds()


origin = subprocess.run(["git", "remote", "get-url", "origin"], capture_output=True, text=True, check=True).stdout.strip()
repo = "/".join(origin.removesuffix(".git").replace(":", "/").split("/")[-2:])
for workflow in WORKFLOWS:
    runs = api(f"repos/{repo}/actions/workflows/{workflow}/runs?per_page=8&status=success")
    print(f"\n== {workflow}: {runs['total_count']} successful runs")
    jobs, steps = collections.defaultdict(list), collections.defaultdict(list)
    for run in runs["workflow_runs"]:
        for job in api(f"repos/{repo}/actions/runs/{run['id']}/jobs?per_page=100")["jobs"]:
            if job["conclusion"] != "success":
                continue
            jobs[job["name"]].append(seconds(job))
            for step in job["steps"]:
                if step["conclusion"] == "success" and step.get("completed_at"):
                    steps[job["name"], step["name"]].append(seconds(step))
    for name, took in sorted(jobs.items(), key=lambda x: -statistics.median(x[1])):
        print(f"{statistics.median(took):6.0f}s (n={len(took)}) {name}")
        for (job, step), t in steps.items():
            if job == name and statistics.median(t) >= 10:
                print(f"{statistics.median(t):14.0f}s {step}")
