//! `--cache-shadow` runs every target fresh and records whether a verified pass would have let the
//! run skip it. A changed fixture file, environment value or compiler each turns "would reuse" off.
//! A would-reuse whose fresh run fails is a disagreement, which disables reuse for the target. Each
//! built test executable is compared with the last passing build of the same file, so a failed
//! run never becomes that build and another build shape never reads as a changed one. Every
//! target gets a shadow record, even one that can never reuse.

use super::rust::{Project, count, project_with, run_exit, run_targets};
use crate::commands::schemas::{bundled, check, validator};
use crate::common;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

/// Counts its run, reads a tracked fixture, and fails while a file the key cannot see exists.
const SOURCE: &str = r#"#[test]
fn counted() {
    use std::io::Write;
    let root = env!("CARGO_MANIFEST_DIR");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{root}/.git/executions"))
        .unwrap();
    file.write_all(b"ran\n").unwrap();
    let fixture = std::fs::read_to_string(format!("{root}/fixtures/data.txt")).unwrap();
    assert!(!fixture.is_empty());
    let unseen = std::path::Path::new(root).join(".git/shadow-fail");
    assert!(!unseen.exists(), "an input the key cannot see");
}
"#;

const TARGET: &str = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
cache-inputs = 'declared'\nreads = ['fixtures/**']\n";

struct Shadowed {
    project: Project,
    _tools: tempfile::TempDir,
    rustc: String,
    mark: PathBuf,
    schema: jsonschema::Validator,
}

impl Shadowed {
    fn new() -> Self {
        let project = project_with(TARGET, SOURCE);
        let dir = project.sample.dir.path();
        fs::create_dir(dir.join("fixtures")).unwrap();
        fs::write(dir.join("fixtures/data.txt"), "one\n").unwrap();
        common::git(dir, &["add", "-A"]);
        common::git(dir, &["commit", "-qm", "fixture"]);
        // A compiler whose version report the test can change, as a toolchain update would.
        let tools = tempfile::tempdir().unwrap();
        let mark = tools.path().join("mark");
        fs::write(&mark, "mark: one\n").unwrap();
        let rustc = tools.path().join("rustc");
        fs::write(
            &rustc,
            "#!/bin/sh\nif [ \"$1\" = -vV ]; then rustc -vV; cat \"$FIXTURE_TOOLCHAIN_MARK\"; \
             exit 0; fi\nexec rustc \"$@\"\n",
        )
        .unwrap();
        let made = std::process::Command::new("chmod")
            .arg("+x")
            .arg(&rustc)
            .status()
            .unwrap();
        assert!(made.success());
        Self {
            project,
            rustc: rustc.to_str().unwrap().to_owned(),
            mark,
            _tools: tools,
            schema: validator(&bundled("run.json")),
        }
    }

    /// One shadow run with `value` as the environment value: its exit and its one target's row,
    /// after checking that the case really ran and the report passes the run schema.
    fn run_as(&self, value: &str) -> (i32, Value) {
        let env = [
            ("RUSTC", self.rustc.as_str()),
            ("FIXTURE_TOOLCHAIN_MARK", self.mark.to_str().unwrap()),
            ("FIXTURE_SHADOW", value),
        ];
        let before = count(&self.project);
        let (exit, report) = run_exit(&self.project, &["--cache-shadow"], &env);
        check(&self.schema, &report, "shadow run");
        assert_eq!(count(&self.project), before + 1, "{report}");
        let target = report["targets"][0].clone();
        assert!(target["reused"].is_null(), "{report}");
        assert!(target["shadow"].is_object(), "{report}");
        (exit, target)
    }

    fn run(&self) -> Value {
        let (exit, target) = self.run_as("one");
        assert_eq!(exit, 0, "{target}");
        target
    }

    /// Runs until a verified pass matches; the first runs of a new checkout store none.
    fn matched(&self) -> Value {
        for _ in 0..4 {
            let target = self.run();
            if target["shadow"]["would_reuse"] == true {
                return target;
            }
        }
        panic!("no shadow run found a matching pass");
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.project.sample.dir.path().join(relative)
    }
}

fn would_not_reuse(target: &Value, part: Option<&str>) {
    let shadow = &target["shadow"];
    assert_eq!(shadow["would_reuse"], false, "{target}");
    assert_eq!(shadow["eligible_ms"], 0.0, "{target}");
    assert!(shadow["agreement"].is_null(), "{target}");
    if let Some(part) = part {
        let changed = target["cache"]["changed"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(changed.iter().any(|name| name == part), "{target}");
    }
}

fn last_passes(target: &Value) -> Vec<String> {
    let binaries = target["shadow"]["binaries"].as_array().unwrap();
    assert!(!binaries.is_empty(), "{target}");
    binaries
        .iter()
        .map(|binary| {
            assert!(binary["sha256"].is_string(), "{target}");
            binary["last_pass"].as_str().unwrap().to_owned()
        })
        .collect()
}

#[test]
fn a_shadow_run_records_would_reuse_and_each_change_turns_it_off() {
    let fixture = Shadowed::new();
    let matched = fixture.matched();
    let shadow = &matched["shadow"];
    assert_eq!(shadow["agreement"], "agreed", "{matched}");
    assert!(shadow["origin"].is_string(), "{matched}");
    assert!(shadow["eligible_ms"].as_f64().unwrap() > 0.0, "{matched}");
    assert_eq!(matched["cache"]["state"], "sampled", "{matched}");
    assert!(
        last_passes(&matched).iter().all(|last| last == "unchanged"),
        "{matched}"
    );

    // The same bytes written again: the key holds content, so the pass still matches, and Cargo
    // links the executable again.
    fs::write(fixture.path("src/lib.rs"), SOURCE).unwrap();
    let rebuilt = fixture.run();
    assert_eq!(rebuilt["shadow"]["would_reuse"], true, "{rebuilt}");
    assert_eq!(rebuilt["shadow"]["agreement"], "agreed", "{rebuilt}");
    assert!(
        last_passes(&rebuilt).iter().all(|last| last == "identical"),
        "{rebuilt}"
    );

    fs::write(fixture.path("fixtures/data.txt"), "two\n").unwrap();
    would_not_reuse(&fixture.run(), None);
    assert_eq!(fixture.run()["shadow"]["would_reuse"], true);

    let (exit, changed) = fixture.run_as("two");
    assert_eq!(exit, 0, "{changed}");
    would_not_reuse(&changed, Some("environment"));

    fs::write(&fixture.mark, "mark: two\n").unwrap();
    would_not_reuse(&fixture.run(), Some("toolchain"));
}

#[test]
fn a_would_reuse_whose_fresh_run_fails_disagrees_and_disables_reuse() {
    let fixture = Shadowed::new();
    fixture.matched();
    fs::write(fixture.path(".git/shadow-fail"), "").unwrap();
    let (exit, failed) = fixture.run_as("one");
    assert_eq!(exit, 1, "{failed}");
    assert_eq!(failed["shadow"]["would_reuse"], true, "{failed}");
    assert_eq!(failed["shadow"]["agreement"], "disagreed", "{failed}");

    // The disagreement disabled reuse, so even with the unseen file gone nothing matches.
    fs::remove_file(fixture.path(".git/shadow-fail")).unwrap();
    let after = fixture.run();
    assert_eq!(after["shadow"]["would_reuse"], false, "{after}");
    let why = after["shadow"]["why"].as_str().unwrap_or_default();
    assert!(why.contains("disabled"), "{after}");
}

#[test]
fn a_failing_run_never_becomes_the_last_passing_build() {
    let fixture = Shadowed::new();
    fixture.run();
    let failing = SOURCE.replace(
        "assert!(!fixture.is_empty());",
        "assert!(fixture.is_empty());",
    );
    fs::write(fixture.path("src/lib.rs"), failing).unwrap();
    let (exit, failed) = fixture.run_as("one");
    assert_eq!(exit, 1, "{failed}");
    assert!(
        last_passes(&failed).iter().all(|last| last == "different"),
        "{failed}"
    );

    // Built again from the passing source, the executable matches the last pass, not the failure.
    fs::write(fixture.path("src/lib.rs"), SOURCE).unwrap();
    let back = fixture.run();
    assert!(
        last_passes(&back).iter().all(|last| last == "identical"),
        "{back}"
    );
}

#[test]
fn a_target_that_can_never_reuse_still_gets_its_shadow_record() {
    let config = format!("{TARGET}[target.cmd]\nrunner = 'command'\ncommand = ['true']\n");
    let project = project_with(&config, SOURCE);
    let (exit, report) = run_targets(&project, &["--cache-shadow"], &["cmd"], &[]);
    assert_eq!(exit, 0, "{report}");
    check(&validator(&bundled("run.json")), &report, "shadow run");
    let shadow = &report["targets"][0]["shadow"];
    assert_eq!(shadow["would_reuse"], false, "{report}");
    assert!(
        shadow["why"]
            .as_str()
            .unwrap_or_default()
            .contains("not eligible"),
        "{report}"
    );
}
