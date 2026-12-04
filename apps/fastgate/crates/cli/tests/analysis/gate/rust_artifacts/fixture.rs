//! A two-package Cargo workspace with independent test binaries and an optional native library.

use crate::common::{self, Sample};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGETS: &str = r#"
[[gate-coverage-exempt]]
paths = ["**"]
rungs = ["lint", "typecheck"]
reason = "This fixture exercises the native Rust test lane."

[target.rust]
runner = "rust"
packages = ["cli-fixture", "leaf-fixture"]
test = ["proof"]
owns = ["Cargo.*", "cli/**", "leaf/**", ".config/nextest.toml"]
"#;

const WORKSPACE: &str = r#"[workspace]
resolver = "3"
members = ["cli", "leaf"]
"#;

const LOCK: &str = r#"version = 4

[[package]]
name = "cli-fixture"
version = "0.1.0"

[[package]]
name = "leaf-fixture"
version = "0.1.0"
"#;

const CLI_CASE: &str = r#"
#[test]
fn cli_runs() {
    let child = std::process::Command::new(env!("CARGO_BIN_EXE_cli-fixture"))
        .output().unwrap();
    assert!(child.status.success());
    assert!(child.stdout.starts_with(b"cli revision "));
}
"#;

const CLI_V1: &str = "fn main() { println!(\"cli revision one\"); }\n";
pub(super) const CLI_V2: &str = "fn main() { println!(\"cli revision two\"); }\n";
pub(super) const CLI_FAILURE: &str = "fn main() { std::process::exit(1); }\n";

pub(super) const LEAF_CASES: &str = r#"
#[test]
fn leaf_alpha() { assert_eq!(2 + 2, 4); }
#[test]
fn leaf_bravo() { assert_eq!(3 * 3, 9); }
#[test]
fn leaf_charlie() { assert_eq!(9 - 3, 6); }
#[test]
fn leaf_delta() { assert_eq!(8 / 2, 4); }
"#;

pub(super) const DSO_CASE: &str = r#"
#[test]
fn leaf_loads_library() {
    let status = std::process::Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/data/lookup"))
        .status().unwrap();
    assert!(status.success(), "{status}");
}
"#;

const LIST_WRAPPER: &str = r#"
experimental = ["wrapper-scripts"]

[[profile.default.scripts]]
list-wrapper = "fixture-list"
"#;

pub(super) struct Workspace {
    sample: Sample,
    base: String,
    tools: String,
    cargo_home: PathBuf,
    rustup: PathBuf,
}

impl Workspace {
    pub(super) fn new(leaf: &str) -> Self {
        let sample = Sample::in_target_dir();
        let cargo = Path::new(env!("CARGO")).canonicalize().unwrap();
        let tools = format!("{}:/usr/bin:/bin", cargo.parent().unwrap().display());
        let rustup = cargo.ancestors().nth(4).unwrap().to_owned();
        let cargo_home = sample.home.path().join("cargo");
        fs::create_dir(&cargo_home).unwrap();
        let head = common::git_command(sample.dir.path(), &["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(head.status.success(), "{head:?}");
        let base = String::from_utf8(head.stdout).unwrap().trim().to_owned();
        let workspace = Self {
            sample: super::super::configure(sample),
            base,
            tools,
            cargo_home,
            rustup,
        };
        workspace.put(
            "fastgate.toml",
            &format!(
                "{}\n{TARGETS}{}",
                common::audit_system_roots(),
                super::super::CONFIG
            ),
        );
        workspace.put("Cargo.toml", WORKSPACE);
        workspace.put(
            ".cargo/config.toml",
            "[target.x86_64-unknown-linux-gnu]\nlinker = '/usr/bin/cc'\n",
        );
        workspace.put("Cargo.lock", LOCK);
        let ignore = fs::read_to_string(workspace.sample.dir.path().join(".gitignore")).unwrap();
        workspace.put(".gitignore", &format!("{ignore}/target/\n"));
        for name in ["cli", "leaf"] {
            workspace.put(
                &format!("{name}/Cargo.toml"),
                &format!(
                    "[package]\nname = '{name}-fixture'\nversion = '0.1.0'\nedition = '2024'\n"
                ),
            );
        }
        workspace.put("leaf/src/lib.rs", "");
        workspace.put("cli/src/main.rs", CLI_V1);
        workspace.put("cli/tests/proof.rs", CLI_CASE);
        workspace.put("leaf/tests/proof.rs", leaf);
        workspace.commit("Configure Rust landing fixture");
        workspace
    }

    pub(super) fn put(&self, path: &str, content: &str) {
        let file = self.sample.dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }

    pub(super) fn commit(&self, title: &str) {
        let root = self.sample.dir.path();
        common::git(root, &["add", "-A"]);
        common::git(root, &["commit", "-qm", title]);
    }

    pub(super) fn gate(&self, reuse: bool, expected: i32) -> Value {
        self.gate_at(reuse, expected, "2")
    }

    pub(super) fn gate_at(&self, reuse: bool, expected: i32, threads: &str) -> Value {
        let cache = if reuse {
            "--landing-reuse"
        } else {
            "--no-cache"
        };
        let env = [
            ("CTL_MERGE", "1"),
            ("PATH", &self.tools),
            ("CARGO_HOME", self.cargo_home.to_str().unwrap()),
            ("RUSTUP_HOME", self.rustup.to_str().unwrap()),
            ("TERM", "dumb"),
            ("TERMINFO", "/usr/share/terminfo"),
            ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ];
        let (report, output) = self.sample.json_with_umask(
            &[
                "gate",
                "--delta",
                &self.base,
                cache,
                "--max-threads",
                threads,
            ],
            &env,
            0o077,
        );
        if common::code(&output) != expected {
            if let Some(path) = report["rungs"][2]["details"]["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|target| target["name"] == "rust")
                .and_then(|target| target["log"].as_str())
                && let Ok(log) = fs::read_to_string(path)
            {
                panic!("expected gate exit {expected}\n{report}\n{log}");
            }
            panic!(
                "expected gate exit {expected}\n{report}\n{}",
                common::stderr(&output)
            );
        }
        report
    }

    pub(super) fn library_fixture(&self) {
        self.put(
            "leaf/data/lookup.c",
            "extern int probe(void);\nint main(void) { return probe(); }\n",
        );
        self.library(0);
        self.cc(&[
            "lookup.c",
            "-L.",
            "-Wl,-rpath,$ORIGIN",
            "-lprobe",
            "-o",
            "lookup",
        ]);
    }

    pub(super) fn library(&self, code: i32) {
        self.put(
            "leaf/data/probe.c",
            &format!("int probe(void) {{ return {code}; }}\n"),
        );
        self.cc(&["-shared", "-fPIC", "probe.c", "-o", "libprobe.so"]);
    }

    pub(super) fn wrap_discovery(&self) -> PathBuf {
        let marker = self.sample.dir.path().join("target/list-wrapper.calls");
        let wrapper = [
            "/bin/sh",
            "-c",
            r#"printf 'listed\n' >> "$1"; shift; exec "$@""#,
            "fixture-list",
            marker.to_str().unwrap(),
        ];
        self.put(
            ".config/nextest.toml",
            &format!(
                "{LIST_WRAPPER}\n[scripts.wrapper.fixture-list]\ncommand = {}\n",
                serde_json::json!(wrapper)
            ),
        );
        marker
    }

    fn cc(&self, args: &[&str]) {
        let result = Command::new("cc")
            .current_dir(self.sample.dir.path().join("leaf/data"))
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", common::stderr(&result));
    }
}
