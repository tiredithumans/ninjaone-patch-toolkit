//! The two checks a release passes before it is published: `deps-only.sh` and
//! `verify-draft.sh`.
//!
//! Both exist to say no, so nearly every test here breaks one thing and expects
//! that. Each runs the real script in a small repository of its own. `gh` is
//! replaced by a stand-in that serves files from disk, so nothing contacts
//! GitHub. The signatures are real, made with `openssl`.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const RELEASE: &str = ".github/workflows/release.yml";
const CI: &str = ".github/workflows/ci.yml";
const CONF: &str = "src-tauri/tauri.conf.json";
const LOCK: &str = "src-tauri/Cargo.lock";

const MANIFEST_TEXT: &str = r#"[package]
name = "app"
version = "1.0.0"
edition = "2024"
rust-version = "1.90"

[dependencies]
anyhow = "1.0.1"
serde = { version = "1.0.1", features = ["derive"] }

[profile.release]
lto = "thin"
"#;

const LOCK_TEXT: &str = r#"[[package]]
name = "anyhow"
version = "1.0.1"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "tauri-plugin-updater"
version = "2.14.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

const CONF_TEXT: &str = r#"{
  "version": "1.0.0",
  "bundle": {
    "version": "2.0.0",
    "targets": "all"
  },
  "plugins": {
    "updater": {
      "endpoints": ["https://example.com/latest.json"],
      "pubkey": "PUBKEY"
    }
  }
}
"#;

const TOOLCHAIN_TEXT: &str = "# Not \"1.90\" but 1.90.0.
[toolchain]
channel = \"1.90.0\"
";

const RELEASE_TEXT: &str = "jobs:
  build:
    runs-on: ubuntu-22.04
    steps:
      - uses: actions/checkout@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa # v7.0.1
      - uses: dtolnay/rust-toolchain@bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb # master
        with:
          toolchain: 1.90.0
      - uses: tauri-apps/tauri-action@cccccccccccccccccccccccccccccccccccccccc # action-v1.0.0
        with:
          tauriScript: npx --yes @tauri-apps/cli@2.12.6
          args: --config src-tauri/updater-build.json
";

const CI_TEXT: &str = "on: push
jobs:
  test:
    permissions:
      contents: read
    steps:
      - run: a 1.7.12 eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee
";

const CHANGELOG_TEXT: &str = "# Changelog

## [Unreleased]

## [1.0.1] - 2026-01-02

### Changed

- Updated the libraries.

## [1.0.0] - 2026-01-01

- First.
";
const NOTES: &str = "### Changed\n\n- Updated the libraries.";

/// The files an installed copy can update to, and the names `latest.json`
/// lists each under.
const UPDATES: [(&str, &[&str]); 6] = [
    (APPIMAGE, &["linux-x86_64", "linux-x86_64-appimage"]),
    (
        "NinjaOne.Patch.Toolkit_1.0.1_amd64.deb",
        &["linux-x86_64-deb"],
    ),
    (
        "NinjaOne.Patch.Toolkit-1.0.1-1.x86_64.rpm",
        &["linux-x86_64-rpm"],
    ),
    (
        "NinjaOne.Patch.Toolkit_1.0.1_x64_en-US.msi",
        &["windows-x86_64", "windows-x86_64-msi"],
    ),
    (SETUP, &["windows-x86_64-nsis"]),
    (
        "NinjaOne.Patch.Toolkit_1.0.1_aarch64.app.tar.gz",
        &["darwin-aarch64", "darwin-aarch64-app"],
    ),
];
const APPIMAGE: &str = "NinjaOne.Patch.Toolkit_1.0.1_amd64.AppImage";
const SETUP: &str = "NinjaOne.Patch.Toolkit_1.0.1_x64-setup.exe";
const DMG: &str = "NinjaOne.Patch.Toolkit_1.0.1_aarch64.dmg";

/// Signs a file the way the Tauri CLI does. $1: key, $2: file, $3: version.
const SIGN: &str = r#"set -eu
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
openssl dgst -blake2b512 -binary "$2" > "$t/hash"
openssl pkeyutl -sign -inkey "$1" -rawin -in "$t/hash" -out "$t/first"
printf 'timestamp:1\tfile:x\tversion:%s' "$3" > "$t/comment"
cat "$t/first" "$t/comment" > "$t/both"
openssl pkeyutl -sign -inkey "$1" -rawin -in "$t/both" -out "$t/second"
{
    echo "untrusted comment: x"
    { printf 'ED12345678'; cat "$t/first"; } | base64 | tr -d '\n'; echo
    printf 'trusted comment: '; cat "$t/comment"; echo
    base64 < "$t/second" | tr -d '\n'; echo
} | base64 | tr -d '\n' > "$2.sig"
"#;

/// Makes the key $1 and prints its public half as tauri.conf.json holds it.
const NEW_KEY: &str = r#"set -eu
openssl genpkey -algorithm ed25519 -out "$1"
{
    echo "untrusted comment: x"
    { printf 'Ed12345678'; openssl pkey -in "$1" -pubout -outform DER | tail -c 32; } | base64
} | base64 | tr -d '\n'
"#;

/// The stand-in for `gh`. It answers the calls the scripts make from files in
/// `$GH_DIR`, and fails on any other. An attestation counts only when every
/// condition on it was asked for.
const GH: &str = r#"#!/bin/sh
repo=tiredithumans/ninjaone-patch-toolkit
case "$1 $2" in
    "run list") cat "$GH_DIR/runs" ;;
    "api --paginate") cat "$GH_DIR/releases" ;;
    "release view")
        case " $* " in
            *" --jq .tagName "*) cat "$GH_DIR/published" ;;
            *) cat "$GH_DIR/release.json" ;;
        esac ;;
    "release download")
        while [ "$1" != --dir ]; do shift; done
        cp "$GH_DIR"/assets/* "$2" ;;
    "attestation verify")
        file=$(basename "$3"); shift 3
        [ "$*" = "--repo $repo --signer-workflow $repo/.github/workflows/release.yml \
--deny-self-hosted-runners --source-ref refs/tags/v1.0.1 --source-digest $(cat "$GH_DIR/commit")" ] &&
            [ ! -e "$GH_DIR/unattested/$file" ] ;;
    *) echo "unexpected: gh $*" >&2; exit 64 ;;
esac
"#;

/// A repository with a published `v1.0.0`, removed when the test ends.
struct Repo(PathBuf);

impl Repo {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "ninjaone-toolkit-it-release-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("repo")).unwrap();
        fs::create_dir_all(root.join("gh/assets")).unwrap();
        fs::create_dir_all(root.join("gh/unattested")).unwrap();
        let repo = Self(root);
        repo.git(&["init", "--quiet", "--initial-branch=main"]);
        repo.git(&["remote", "add", "origin", "."]);
        for tree in ["src-tauri", "web-rs"] {
            repo.write(&format!("{tree}/Cargo.toml"), MANIFEST_TEXT);
            repo.write(&format!("{tree}/Cargo.lock"), LOCK_TEXT);
            repo.write(&format!("{tree}/src/main.rs"), "fn main() {}\n");
        }
        let key = repo.sh(NEW_KEY, &["key"]);
        repo.write(CONF, &CONF_TEXT.replace("PUBKEY", &key));
        repo.write("rust-toolchain.toml", TOOLCHAIN_TEXT);
        repo.write("CHANGELOG.md", CHANGELOG_TEXT);
        repo.write(RELEASE, RELEASE_TEXT);
        repo.write(CI, CI_TEXT);
        repo.commit("v1.0.0");
        repo.stand_in("gh", GH);
        repo.serve("published", "v1.0.0\n");
        repo
    }

    fn dir(&self) -> PathBuf {
        self.0.join("repo")
    }

    /// Runs a small script in `gh/`, where the key and the assets are.
    fn sh(&self, text: &str, args: &[&str]) -> String {
        let mut command = Command::new("bash");
        command.args(["-c", text, "bash"]).args(args);
        let out = isolated(&mut command, &self.0.join("gh"));
        assert!(out.status.success(), "{}", self::text(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.dir().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn edit(&self, file: &str, from: &str, to: &str) {
        let text = fs::read_to_string(self.dir().join(file)).unwrap();
        assert!(text.contains(from), "{file} does not contain {from:?}");
        self.write(file, &text.replace(from, to));
    }

    fn git(&self, args: &[&str]) -> String {
        let out = isolated(Command::new("git").args(args), &self.dir());
        assert!(out.status.success(), "git {args:?}: {}", text(&out));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, tag: &str) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--allow-empty", "--message", tag]);
        self.git(&["tag", "--annotate", "--message", tag, tag]);
    }

    /// Makes what the test wrote part of the published release.
    fn republish(&self) {
        self.git(&["tag", "--delete", "v1.0.0"]);
        self.commit("v1.0.0");
    }

    /// Gives all three manifests the version `1.0.1`.
    fn bump(&self) {
        for file in ["src-tauri/Cargo.toml", "web-rs/Cargo.toml", CONF] {
            self.edit(file, "\"1.0.0\"", "\"1.0.1\"");
        }
    }

    /// Commits what the test changed as `v1.0.1` and compares it with `v1.0.0`.
    fn deps_only(&self) -> Output {
        self.commit("v1.0.1");
        self.check("deps-only.sh", &["v1.0.1"])
    }

    /// A finished `v1.0.1` with everything a good draft has.
    fn draft(name: &str) -> Self {
        let repo = Self::new(name);
        repo.bump();
        repo.finish_draft();
        repo
    }

    fn finish_draft(&self) {
        self.commit("v1.0.1");
        let commit = self.git(&["rev-parse", "v1.0.1^{commit}"]);
        self.serve("commit", &commit);
        self.serve("runs", &format!("push 7 completed success {commit}\n"));
        self.serve("releases", "draft\n");
        for (file, _) in UPDATES {
            self.serve(&format!("assets/{file}"), file);
            self.sign(file, "1.0.1");
        }
        self.serve(&format!("assets/{DMG}"), "dmg");
        self.serve_latest(|_| ());
        self.serve_release(|_| ());
    }

    fn sign(&self, file: &str, version: &str) {
        self.sh(SIGN, &["key", &format!("assets/{file}"), version]);
    }

    /// Writes the `latest.json` tauri-action would, changed by `edit`.
    fn serve_latest(&self, edit: impl Fn(&mut Value)) {
        let mut latest = json!({
            "version": "1.0.1", "notes": NOTES, "pub_date": "2026-01-02T00:00:00Z", "platforms": {}
        });
        for (file, names) in UPDATES {
            let signature =
                fs::read_to_string(self.0.join(format!("gh/assets/{file}.sig"))).unwrap();
            for name in names {
                latest["platforms"][name] =
                    json!({ "signature": signature, "url": format!("https://api/{file}") });
            }
        }
        edit(&mut latest);
        self.serve("assets/latest.json", &latest.to_string());
    }

    /// Describes the release as GitHub would, listing the files now served,
    /// changed by `edit`.
    fn serve_release(&self, edit: impl Fn(&mut Value)) {
        let assets: Vec<Value> = fs::read_dir(self.0.join("gh/assets"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .map(|name| json!({ "name": name, "apiUrl": format!("https://api/{name}") }))
            .collect();
        let mut release =
            json!({ "name": "v1.0.1", "isPrerelease": false, "body": NOTES, "assets": assets });
        edit(&mut release);
        self.serve("release.json", &release.to_string());
    }

    /// Puts a script in front of the real command of that name.
    fn stand_in(&self, name: &str, text: &str) {
        let bin = self.0.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join(name), text).unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn serve(&self, file: &str, text: &str) {
        fs::write(self.0.join("gh").join(file), text).unwrap();
    }

    fn verify_draft(&self) -> Output {
        self.check("verify-draft.sh", &["v1.0.1"])
    }

    fn check(&self, name: &str, args: &[&str]) -> Output {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../scripts")
            .join(name);
        let real = std::env::var("PATH").unwrap();
        let out = isolated(
            Command::new(script)
                .args(args)
                .env("PATH", format!("{}:{real}", self.0.join("bin").display()))
                .env("GH_DIR", self.0.join("gh")),
            &self.dir(),
        );
        // Whatever the result, a check leaves nothing behind in the clone.
        let left = self.git(&["for-each-ref", "refs/verify-draft", "refs/deps-only"]);
        assert_eq!(left, "");
        out
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs a command in `dir`, unaffected by the git settings of the machine or of
/// a git hook the tests may be running under.
fn isolated(command: &mut Command, dir: &Path) -> Output {
    for name in ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE"] {
        command.env_remove(name);
    }
    command
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[track_caller]
fn passes(out: &Output) {
    assert_eq!(out.status.code(), Some(0), "{}", text(out));
}

/// Fails, and says why: a check that failed for another reason proves nothing.
#[track_caller]
fn fails_naming(out: &Output, reason: &str) {
    let text = text(out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    let named = text
        .lines()
        .any(|line| line.starts_with("FAIL") && line.contains(reason));
    assert!(named, "no FAIL line names {reason:?}:\n{text}");
}

/// Does not start: exit code 2, before anything was compared.
#[track_caller]
fn refuses(out: &Output, reason: &str) {
    let text = text(out);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains(reason), "{text}");
}

// --- deps-only.sh ----------------------------------------------------------

/// Everything a refresh, a toolchain move and a release commit touch.
#[test]
fn a_maintenance_release_is_dependencies_only() {
    let repo = Repo::new("bumps");
    repo.bump();
    for tree in ["src-tauri", "web-rs"] {
        let manifest = format!("{tree}/Cargo.toml");
        repo.edit(&manifest, "anyhow = \"1.0.1\"", "anyhow = \"1.0.2\"");
        repo.edit(&manifest, "{ version = \"1.0.1\"", "{ version = \"1.0.2\"");
        repo.edit(&manifest, "\"1.90\"", "\"1.91\"");
        repo.edit(&format!("{tree}/Cargo.lock"), "1.0.1", "1.0.2");
    }
    for file in ["rust-toolchain.toml", RELEASE] {
        repo.edit(file, "1.90.0", "1.91.0");
    }
    repo.edit(RELEASE, &"a".repeat(40), &"d".repeat(40));
    repo.edit(RELEASE, "# v7.0.1", "# v7.0.2");
    repo.edit(CI, "1.7.12", "1.7.13");
    repo.edit(CI, &"e".repeat(64), &"f".repeat(64));
    for file in [
        "THIRD-PARTY-LICENSES.md",
        "CHANGELOG.md",
        "docs/images/screenshot.png",
        "scripts/package.json",
        "scripts/package-lock.json",
        ".github/dependabot.yml",
        ".claude/skills/maintain/SKILL.md",
    ] {
        repo.write(file, "x\n");
    }
    passes(&repo.deps_only());
}

#[test]
fn a_file_that_can_reach_a_user_or_a_check_is_not() {
    let repo = Repo::new("files");
    let files = [
        "src-tauri/src/main.rs",
        "src-tauri/src/help.md",
        "src-tauri/build.rs",
        "src-tauri/.cargo/config.toml",
        "src-tauri/capabilities/default.json",
        "src-tauri/updater-build.json",
        "web-rs/src/main.rs",
        "web-rs/index.html",
        ".cargo/config.toml",
        ".cargo/audit.toml",
        ".github/actions/build/action.yml",
        "about.toml",
        "deny.toml",
        "justfile",
        "LICENSE-MIT",
        "remediation/Install.ps1",
        "scripts/verify-draft.sh",
    ];
    for file in files {
        repo.write(file, "x\n");
    }
    let out = repo.deps_only();
    for file in files {
        fails_naming(&out, &format!("{file} changed"));
    }
}

/// `git diff` reports a move as one new name unless it is told not to.
#[test]
fn a_source_file_moved_out_is_not() {
    let repo = Repo::new("moved");
    repo.write("docs/main.rs", "fn main() {}\n");
    fs::remove_file(repo.dir().join("web-rs/src/main.rs")).unwrap();
    fails_naming(&repo.deps_only(), "web-rs/src/main.rs changed");
}

#[test]
fn a_manifest_change_beyond_versions_is_not() {
    for (name, file, from, to) in [
        ("feature", "src-tauri/Cargo.toml", "[\"derive\"]", "[]"),
        ("profile", "web-rs/Cargo.toml", "\"thin\"", "\"fat\""),
        ("edition", "web-rs/Cargo.toml", "\"2024\"", "\"2021\""),
        (
            "new-crate",
            "web-rs/Cargo.toml",
            "[profile",
            "syn = \"2\"\n\n[profile",
        ),
        (
            "git",
            "src-tauri/Cargo.toml",
            "= \"1.0.1\"",
            "= { git = \"https://example.com/a\" }",
        ),
        ("key", CONF, "\"pubkey\": \"", "\"pubkey\": \"A"),
        ("address", CONF, "example.com", "example.org"),
        ("other-version", CONF, "2.0.0", "2.0.1"),
        ("channel", "rust-toolchain.toml", "\"1.90.0\"", "\"beta\""),
    ] {
        let repo = Repo::new(&format!("manifest-{name}"));
        repo.edit(file, from, to);
        fails_naming(&repo.deps_only(), &format!("{file} changed in more"));
    }
}

/// `[dependencies.NAME]` has keys that are not versions.
#[test]
fn a_dependency_table_that_names_another_crate_is_not() {
    let repo = Repo::new("table");
    let table = |package: &str| {
        format!(
            "{MANIFEST_TEXT}\n[dependencies.toml]\npackage = \"{package}\"\nversion = \"1.0.0\"\n"
        )
    };
    repo.write("web-rs/Cargo.toml", &table("toml"));
    repo.republish();
    repo.write("web-rs/Cargo.toml", &table("toml-evil"));
    fails_naming(&repo.deps_only(), "web-rs/Cargo.toml changed in more");
}

/// tauri-action and the Tauri CLI are versions too, but they write and sign the
/// installers. In a quoted program that spans lines, a `#` line can close the
/// quotes and run a command.
#[test]
fn a_release_workflow_change_beyond_pins_is_not() {
    for (name, from, to) in [
        ("step", "args: ", "args: --verbose "),
        ("runner", "ubuntu-22.04", "ubuntu-latest"),
        ("action", "actions/checkout@", "someone/checkout@"),
        ("tag", "@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "@v7"),
        ("tauri-action", "action-v1.0.0", "action-v1.0.1"),
        ("tauri-cli", "cli@2.12.6", "cli@2.13.0"),
        ("comment", "    steps:", "    # '; echo x; '\n    steps:"),
    ] {
        let repo = Repo::new(&format!("workflow-{name}"));
        repo.edit(RELEASE, from, to);
        fails_naming(&repo.deps_only(), "release.yml changed in more");
    }
}

/// A workflow can replace the files after the checks. None of these may pass,
/// however it is written.
#[test]
fn a_workflow_change_beyond_versions_is_not() {
    for (name, from, to) in [
        ("trigger", "on: push", "on: [push, release]"),
        ("write", "contents: read", "contents: write"),
        (
            "quoted",
            "    steps:",
            "    \"permissions\": write-all\n    steps:",
        ),
        (
            "return",
            "    steps:",
            "    # x\r    permissions: write-all\n    steps:",
        ),
        (
            "step",
            "run: a",
            "run: gh release upload v1.0.1 evil --clobber",
        ),
    ] {
        let repo = Repo::new(&format!("ci-{name}"));
        repo.edit(CI, from, to);
        fails_naming(&repo.deps_only(), "ci.yml changed in more");
    }
}

#[test]
fn a_new_workflow_is_not() {
    let repo = Repo::new("new-workflow");
    repo.write(".github/workflows/post.yml", "on: release\n");
    fails_naming(&repo.deps_only(), "post.yml was added or removed");
}

#[test]
fn a_pin_that_moved_under_the_same_version_is_not() {
    let repo = Repo::new("moved-pin");
    repo.edit(RELEASE, &"a".repeat(40), &"d".repeat(40));
    fails_naming(&repo.deps_only(), "actions/checkout v7.0.1");
}

#[test]
fn a_crate_from_outside_crates_io_is_not() {
    for tree in ["src-tauri", "web-rs"] {
        let repo = Repo::new(&format!("source-{tree}"));
        repo.edit(&format!("{tree}/Cargo.lock"), "registry+", "git+");
        fails_naming(
            &repo.deps_only(),
            &format!("{tree}/Cargo.lock takes crates from"),
        );
    }
}

/// Neither is one whose lockfile no longer says which updater is in it.
#[test]
fn another_version_of_the_updater_is_not() {
    let repo = Repo::new("updater");
    repo.edit(LOCK, "2.14.1", "2.15.0");
    let moved = "tauri-plugin-updater went from 2.14.1 to 2.15.0";
    fails_naming(&repo.deps_only(), moved);
    let repo = Repo::new("no-updater");
    repo.edit(LOCK, "tauri-plugin-updater", "x");
    repo.republish();
    let unknown = "tauri-plugin-updater went from none to none";
    fails_naming(&repo.deps_only(), unknown);
}

/// The draft before this one was never published. What it changed counts.
#[test]
fn a_change_that_came_with_an_unpublished_draft_is_not() {
    let repo = Repo::new("two-drafts");
    repo.edit("src-tauri/src/main.rs", "{}", "{ println!(); }");
    repo.commit("v1.0.1");
    repo.commit("v1.0.2");
    fails_naming(&repo.check("deps-only.sh", &["v1.0.2"]), "main.rs changed");
    // The release to compare with is not the caller's choice.
    refuses(&repo.check("deps-only.sh", &["v1.0.2", "v1.0.1"]), "usage");
    repo.serve("published", "v1.0.2\n");
    let out = repo.check("deps-only.sh", &["v1.0.2"]);
    refuses(&out, "the latest published release is v1.0.2");
}

/// The tag was deleted and made again from another clone, with a source change.
#[test]
fn the_tag_on_github_counts_and_not_the_local_one() {
    let repo = Repo::new("retagged");
    repo.git(&["clone", "--quiet", "--bare", ".", "../origin"]);
    repo.git(&["remote", "set-url", "origin", "../origin"]);
    repo.edit("web-rs/src/main.rs", "{}", "{ println!(); }");
    repo.commit("v1.0.1");
    repo.git(&["push", "--quiet", "origin", "main", "v1.0.1"]);
    repo.git(&["reset", "--quiet", "--hard", "v1.0.0"]);
    repo.git(&["tag", "--delete", "v1.0.1"]);
    fails_naming(&repo.deps_only(), "web-rs/src/main.rs changed");
}

#[test]
fn a_lower_version_than_the_published_one_is_not() {
    let repo = Repo::new("lower");
    repo.commit("v0.9.9");
    let out = repo.check("deps-only.sh", &["v0.9.9"]);
    fails_naming(&out, "v0.9.9 is not newer than v1.0.0");
}

/// What was fixed only in the published release would be missing from this one.
#[test]
fn a_release_beside_the_published_one_is_not() {
    let repo = Repo::new("beside");
    repo.git(&["checkout", "--quiet", "--orphan", "other"]);
    fails_naming(&repo.deps_only(), "v1.0.0 is not an ancestor of v1.0.1");
}

/// A tool that fails leaves nothing to compare, which must not read as equal.
#[test]
fn a_failure_to_compare_is_not_a_pass() {
    for (tool, call) in [("git", "diff-tree"), ("awk", "*section*")] {
        let repo = Repo::new(&format!("broken-{tool}"));
        repo.edit("src-tauri/Cargo.toml", "\"thin\"", "\"fat\"");
        repo.commit("v1.0.1");
        repo.stand_in(
            tool,
            &format!("#!/bin/sh\ncase \"$1\" in {call}) exit 127 ;; esac\nPATH=\"${{PATH#*:}}\" exec {tool} \"$@\"\n"),
        );
        let out = repo.check("deps-only.sh", &["v1.0.1"]);
        assert_eq!(out.status.code(), Some(127), "{tool}: {}", text(&out));
    }
}

// --- verify-draft.sh -------------------------------------------------------

#[test]
fn a_good_draft_passes() {
    let repo = Repo::draft("good");
    passes(&repo.verify_draft());
    // Another check may be running in this clone, so its branches stay as they are.
    assert_eq!(repo.git(&["for-each-ref", "refs/remotes"]), "");
    // The Windows build wrote latest.json last, and the page was edited by hand.
    let windows = json!(NOTES.replace('\n', "\r\n"));
    repo.serve_latest(|latest| latest["notes"] = windows.clone());
    repo.serve_release(|release| release["body"] = windows.clone());
    passes(&repo.verify_draft());
}

#[test]
fn a_missing_or_an_extra_file_fails() {
    let repo = Repo::draft("missing");
    let assets = repo.0.join("gh/assets");
    for file in [DMG, SETUP, &format!("{SETUP}.sig"), "latest.json"] {
        fs::rename(assets.join(file), repo.0.join("away")).unwrap();
        repo.serve_release(|_| ());
        fails_naming(&repo.verify_draft(), "files, <");
        fs::rename(repo.0.join("away"), assets.join(file)).unwrap();
    }
    repo.serve("assets/extra.exe", "x");
    repo.serve_release(|_| ());
    fails_naming(&repo.verify_draft(), "files, <");
}

#[test]
fn a_changed_file_fails() {
    let repo = Repo::draft("changed");
    repo.serve(&format!("assets/{APPIMAGE}"), "x");
    fails_naming(&repo.verify_draft(), &format!("refuse {APPIMAGE}"));
}

/// Signed with the right key, but as another version: installed copies refuse it.
#[test]
fn an_older_file_signed_with_the_same_key_fails() {
    let repo = Repo::draft("older");
    repo.sign(SETUP, "1.0.0");
    repo.serve_latest(|_| ());
    fails_naming(&repo.verify_draft(), &format!("refuse {SETUP}"));
}

/// The version was edited after signing, to pass an older file off as this one.
#[test]
fn a_relabelled_signature_fails() {
    let repo = Repo::draft("relabelled");
    repo.sign(SETUP, "1.0.0");
    let relabel = r#"sig=$(base64 -d < "$1" | sed 's/version:1.0.0/version:1.0.1/' | base64)
        tr -d '\n' <<< "$sig" > "$1""#;
    repo.sh(relabel, &[&format!("assets/{SETUP}.sig")]);
    repo.serve_latest(|_| ());
    fails_naming(&repo.verify_draft(), &format!("refuse {SETUP}"));
}

/// Installed copies hold the key of the published release. In a key change
/// (docs/RELEASING.md) this tag has the new key and is still signed with the old.
#[test]
fn the_key_of_the_published_release_counts() {
    let repo = Repo::new("new-key");
    let old = repo.sh("jq -r .plugins.updater.pubkey ../repo/$1", &[CONF]);
    let new = repo.sh(NEW_KEY, &["new-key"]);
    repo.bump();
    repo.edit(CONF, old.trim(), &new);
    repo.finish_draft();
    passes(&repo.verify_draft());
    repo.sh("mv new-key key", &[]);
    repo.sign(SETUP, "1.0.1");
    repo.serve_latest(|_| ());
    fails_naming(&repo.verify_draft(), &format!("refuse {SETUP}"));
}

#[test]
fn a_latest_json_that_does_not_follow_from_the_files_fails() {
    let repo = Repo::draft("latest");
    let edits: [fn(&mut Value); 6] = [
        |latest| latest["version"] = json!("1.0.2"),
        |latest| latest["notes"] = json!("x"),
        |latest| latest["platforms"]["linux-x86_64"]["url"] = json!("https://api/x"),
        |latest| latest["platforms"]["linux-x86_64"]["signature"] = json!("x"),
        |latest| latest["platforms"]["darwin-x86_64"] = json!({}),
        // v0.6.1 was published like this.
        |latest| {
            let platforms = latest["platforms"].as_object_mut().unwrap();
            platforms.remove("darwin-aarch64");
        },
    ];
    for edit in edits {
        repo.serve_latest(edit);
        fails_naming(&repo.verify_draft(), "latest.json, <");
    }
}

/// The .dmg has no signature, so nothing else would notice.
#[test]
fn a_file_the_workflow_did_not_make_fails() {
    let repo = Repo::draft("unattested");
    repo.serve(&format!("unattested/{DMG}"), "");
    fails_naming(&repo.verify_draft(), &format!("attestation of {DMG}"));
}

/// The page lists it, so only the count shows that it was never checked.
#[test]
fn a_file_that_was_not_downloaded_fails() {
    let repo = Repo::draft("not-downloaded");
    fs::remove_file(repo.0.join("gh/assets").join(DMG)).unwrap();
    fails_naming(&repo.verify_draft(), "13 files have a valid attestation");
}

#[test]
fn a_title_or_a_pre_release_flag_that_is_wrong_fails() {
    let repo = Repo::draft("title");
    repo.serve_release(|release| release["name"] = json!("v1.0.0"));
    fails_naming(&repo.verify_draft(), "title and pre-release flag: v1.0.0");
    repo.serve_release(|release| release["isPrerelease"] = json!(true));
    fails_naming(&repo.verify_draft(), "pre-release flag: v1.0.1 true");
}

#[test]
fn notes_that_are_not_the_changelog_section_fail() {
    let repo = Repo::draft("notes");
    repo.serve_release(|release| release["body"] = json!("### Changed\n\n- Something else."));
    fails_naming(&repo.verify_draft(), "the notes differ");
}

/// Empty notes equal an empty section.
#[test]
fn a_changelog_section_without_text_fails() {
    let repo = Repo::new("no-notes");
    repo.bump();
    repo.edit("CHANGELOG.md", NOTES, "");
    repo.finish_draft();
    repo.serve_release(|release| release["body"] = json!(""));
    fails_naming(&repo.verify_draft(), "CHANGELOG.md has no text for 1.0.1");
}

#[test]
fn a_manifest_with_another_version_fails() {
    for file in ["src-tauri/Cargo.toml", "web-rs/Cargo.toml", CONF] {
        let repo = Repo::new(&format!("version-{}", file.replace('/', "-")));
        repo.bump();
        repo.edit(file, "\"1.0.1\"", "\"1.0.0\"");
        repo.finish_draft();
        fails_naming(&repo.verify_draft(), "the manifests say");
    }
}

/// A tag called `main` would otherwise be fetched in place of the branch.
#[test]
fn a_tag_that_is_not_on_main_fails() {
    let repo = Repo::draft("off-main");
    repo.git(&["switch", "--quiet", "--detach", "v1.0.1"]);
    repo.git(&["branch", "--force", "main", "v1.0.0"]);
    fails_naming(&repo.verify_draft(), "which is not on main");
    repo.git(&["tag", "main", "v1.0.1^{commit}"]);
    fails_naming(&repo.verify_draft(), "which is not on main");
}

#[test]
fn a_build_that_failed_or_built_another_commit_fails() {
    let repo = Repo::draft("run");
    let commit = repo.git(&["rev-parse", "v1.0.1^{commit}"]);
    repo.serve("runs", &format!("push 7 completed failure {commit}\n"));
    fails_naming(&repo.verify_draft(), "build run: push 7 completed failure");
    let other = repo.git(&["rev-parse", "v1.0.0^{commit}"]);
    let good = format!("push 7 completed success {commit}\n");
    repo.serve("runs", &format!("push 8 completed success {other}\n{good}"));
    fails_naming(&repo.verify_draft(), "build run: push 8 completed success");
    repo.serve("runs", "");
    fails_naming(&repo.verify_draft(), "build run: none found");
    // The tag was made twice and the first build is still going.
    repo.serve("runs", &format!("{good}push 6 in_progress  {commit}\n"));
    fails_naming(&repo.verify_draft(), "still building for this tag: run 6");
}

#[test]
fn a_draft_beside_a_published_release_fails() {
    let repo = Repo::draft("twice");
    repo.serve("releases", "draft\npublished\n");
    fails_naming(
        &repo.verify_draft(),
        "releases with this tag: draft, published",
    );
}

/// Each of these would turn every signature or the branch check red for no reason.
#[test]
fn a_machine_that_cannot_check_is_told_so() {
    let repo = Repo::draft("machine");
    fs::write(
        repo.dir().join(".git/shallow"),
        repo.git(&["rev-parse", "v1.0.0^{commit}"]),
    )
    .unwrap();
    refuses(&repo.verify_draft(), "needs a full clone");
    repo.stand_in("openssl", "#!/bin/sh\necho 'LibreSSL 3.3.6'\n");
    refuses(&repo.verify_draft(), "needs OpenSSL 3 or newer");
}
