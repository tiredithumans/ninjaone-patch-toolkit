//! `scripts/wait-checks.sh`, which decides whether a pull request may merge.
//!
//! The real script runs against a stand-in `gh` that serves the answers of a
//! test one after the other, and a stand-in `sleep` that does not wait. Nothing
//! contacts GitHub.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const GATE: &str = "Backend (src-tauri)";
const MACOS: &str = "Backend on macOS (not required)";
const NO_MACHINE: &str =
    "The job was not acquired by Runner of type hosted even after multiple attempts";

/// Serves `checks.1`, `checks.2`, … and then the last one again. An empty file
/// is a pull request without checks. Any call the script should not make fails.
const GH: &str = r#"#!/bin/sh
case "$1 $2" in
    "pr checks")
        n=$(($(cat "$DIR/n") + 1))
        [ -e "$DIR/checks.$n" ] || n=$((n - 1))
        echo "$n" > "$DIR/n"
        [ -s "$DIR/checks.$n" ] || { echo "no checks reported" >&2; exit 1; }
        echo "hint: gh prints advice here" >&2
        cat "$DIR/checks.$n" ;;
    "api repos/{owner}/{repo}/check-runs/"*) cat "$DIR/annotations" ;;
    "run rerun")
        [ ! -e "$DIR/refuse" ] || { echo "run is still in progress" >&2; exit 1; }
        echo "$3 $4" >> "$DIR/reruns" ;;
    *) echo "unexpected: gh $*" >&2; exit 64 ;;
esac
"#;

/// A directory with the stand-ins, removed when the test ends.
struct Pr(PathBuf);

struct Answer {
    code: i32,
    text: String,
    reruns: String,
}

impl Drop for Pr {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}

/// One check as `gh pr checks --json` prints it. `job` tells two tries apart.
fn check(name: &str, state: &str, job: u32) -> serde_json::Value {
    let bucket = match state {
        "SUCCESS" => "pass",
        "SKIPPED" => "skipping",
        "FAILURE" => "fail",
        "CANCELLED" => "cancel",
        _ => "pending",
    };
    serde_json::json!({
        "name": name, "state": state, "bucket": bucket,
        "link": format!("https://github.com/o/r/actions/runs/7/job/{job}"),
    })
}

/// Every other check is green, and macOS is in this state.
fn macos(state: &str, job: u32) -> Vec<serde_json::Value> {
    vec![check(GATE, "SUCCESS", 1), check(MACOS, state, job)]
}

/// Runs the script against these answers.
fn run(name: &str, args: &[&str], annotation: &str, rounds: &[Vec<serde_json::Value>]) -> Answer {
    let dir = std::env::temp_dir().join(format!(
        "ninjaone-toolkit-it-checks-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("bin")).unwrap();
    let pr = Pr(dir);
    for (tool, text) in [("gh", GH), ("sleep", "#!/bin/sh\n")] {
        let file = pr.0.join("bin").join(tool);
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(pr.0.join("n"), "0").unwrap();
    fs::write(pr.0.join("reruns"), "").unwrap();
    if name == "refused" {
        fs::write(pr.0.join("refuse"), "").unwrap();
    }
    let annotations = serde_json::json!([{ "message": annotation }]);
    fs::write(pr.0.join("annotations"), annotations.to_string()).unwrap();
    for (i, checks) in rounds.iter().enumerate() {
        let text = if checks.is_empty() {
            String::new()
        } else {
            serde_json::to_string(checks).unwrap()
        };
        fs::write(pr.0.join(format!("checks.{}", i + 1)), text).unwrap();
    }
    let path = format!(
        "{}:{}",
        pr.0.join("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let out = Command::new("bash")
        .arg(root().join("scripts/wait-checks.sh"))
        .arg("12")
        .args(args)
        .env("PATH", path)
        .env("DIR", &pr.0)
        .output()
        .unwrap();
    Answer {
        code: out.status.code().unwrap(),
        text: String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned(),
        reruns: fs::read_to_string(pr.0.join("reruns")).unwrap(),
    }
}

#[track_caller]
fn expect(answer: &Answer, code: i32, names: &str) {
    assert_eq!(answer.code, code, "{}", answer.text);
    assert!(answer.text.contains(names), "{}", answer.text);
}

#[test]
fn a_mac_that_never_came_does_not_hold_a_merge() {
    for state in ["QUEUED", "CANCELLED"] {
        let got = run(
            &format!("free-{state}"),
            &[],
            NO_MACHINE,
            &[macos(state, 2)],
        );
        expect(&got, 0, "without a macOS result");
        assert_eq!(got.reruns, "");
    }
}

#[test]
fn a_real_macos_failure_stops_the_merge() {
    let got = run("mac-red", &[], "", &[macos("FAILURE", 2)]);
    expect(&got, 1, MACOS);
}

/// It has its machine, so the answer is minutes away and may be a failure.
#[test]
fn a_running_macos_job_is_waited_for() {
    let rounds = [macos("IN_PROGRESS", 2), macos("FAILURE", 2)];
    expect(&run("mac-runs", &[], "", &rounds), 1, MACOS);
}

/// None of these is required on GitHub, which would merge past them.
#[test]
fn any_other_red_check_stops_the_merge_and_is_named() {
    for state in ["FAILURE", "CANCELLED"] {
        let mut checks = macos("SUCCESS", 2);
        checks.push(check("Remediation scripts (Pester)", state, 3));
        let got = run(&format!("other-{state}"), &[], "", &[checks]);
        expect(&got, 1, "Remediation scripts (Pester)");
    }
}

/// The first answers after a push: no checks, then only a part of them.
#[test]
fn it_waits_until_every_check_is_there_and_done() {
    let mut late = macos("SUCCESS", 2);
    late.push(check("shellcheck", "IN_PROGRESS", 3));
    let mut red = macos("SUCCESS", 2);
    red.push(check("shellcheck", "FAILURE", 3));
    let rounds = [vec![], vec![check("changes", "SUCCESS", 4)], late, red];
    expect(&run("late", &[], "", &rounds), 1, "shellcheck");
}

#[test]
fn a_pull_request_that_gets_no_checks_is_not_a_pass() {
    expect(&run("none", &[], "", &[vec![]]), 1, "no checks reported");
    let only_the_bot = [vec![check("Enable auto-merge", "SKIPPED", 4)]];
    expect(&run("no-gate", &[], "", &only_the_bot), 1, GATE);
}

#[test]
fn a_release_waits_for_the_mac() {
    let rounds = [macos("QUEUED", 2), macos("SUCCESS", 2)];
    let got = run("release", &["--macos"], "", &rounds);
    expect(&got, 0, "macOS passed");
}

/// GitHub goes on showing the old try for a moment after the re-run.
#[test]
fn a_release_asks_for_a_mac_again() {
    let rounds = [
        macos("CANCELLED", 2),
        macos("CANCELLED", 2),
        macos("QUEUED", 5),
        macos("SUCCESS", 5),
    ];
    let got = run("again", &["--macos"], NO_MACHINE, &rounds);
    expect(&got, 0, "macOS passed");
    assert_eq!(got.reruns, "7 --failed\n");
}

#[test]
fn a_release_gives_up_after_three_tries_with_its_own_exit_code() {
    let rounds = [
        macos("CANCELLED", 2),
        macos("CANCELLED", 3),
        macos("CANCELLED", 4),
    ];
    let got = run("three", &["--macos"], NO_MACHINE, &rounds);
    expect(&got, 2, "no Mac");
    assert_eq!(got.reruns, "7 --failed\n7 --failed\n");
}

#[test]
fn a_rerun_that_github_keeps_refusing_ends_the_wait() {
    let got = run(
        "refused",
        &["--macos"],
        NO_MACHINE,
        &[macos("CANCELLED", 2)],
    );
    expect(&got, 1, "could not start");
    assert_eq!(got.text.matches("still in progress").count(), 15);
}

/// It hung until its time was up, or a person stopped it. Neither is a missing
/// Mac, so it holds any merge, and a re-run is not the script's to make.
#[test]
fn a_macos_job_cancelled_for_another_reason_stops_the_merge() {
    let timeout = "The job has exceeded the maximum execution time of 45m0s";
    for args in [&[][..], &["--macos"]] {
        let name = format!("hung-{}", args.len());
        let got = run(&name, args, timeout, &[macos("CANCELLED", 2)]);
        expect(&got, 1, MACOS);
        assert_eq!(got.reruns, "");
    }
}

#[test]
fn a_release_needs_a_macos_result_and_not_a_skipped_job() {
    let skipped = run("skipped", &["--macos"], "", &[macos("SKIPPED", 2)]);
    expect(&skipped, 1, MACOS);
    let absent = [vec![check(GATE, "SUCCESS", 1)]];
    expect(&run("absent", &["--macos"], "", &absent), 1, MACOS);
}

/// The script knows both jobs by name, and the required one must not wait for
/// the Mac.
#[test]
fn ci_has_both_jobs_and_the_gate_does_not_need_the_mac() {
    let ci = fs::read_to_string(root().join(".github/workflows/ci.yml")).unwrap();
    let job = |name: &str| {
        let start = ci.find(&format!("    name: {name}\n")).expect(name);
        ci[start..].split("\n\n").next().unwrap().to_owned()
    };
    assert!(job(MACOS).contains("runs-on: macos-latest"));
    assert!(job(GATE).contains("needs: [changes, rust]"));
    let matrix = ci.lines().find(|l| l.trim().starts_with("os: [")).unwrap();
    assert!(!matrix.contains("macos-latest"), "{matrix}");
}
