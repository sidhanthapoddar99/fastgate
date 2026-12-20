//! `[gate.without-paths]` leaves a rung's proof unrequired for the changed sources it names, and
//! nothing else: the units still run, their findings still fail the rung, and a changed source the
//! waiver does not name still needs a unit's pass.

use super::{CONFIG, fs, git, project, report_with_env};
use crate::common::Sample;
use serde_json::{Value, json};

/// The fixture with `waivers` as its `[gate.without-paths]` table.
fn waiving(waivers: &str) -> Sample {
    let sample = project();
    let root = sample.dir.path();
    let config = format!("[gate.without-paths]\n{waivers}\n{CONFIG}");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    git(root, &["commit", "-qam", "waive the scratch folder"]);
    sample
}

const SCRATCH: &str = "lint = [\"src/scratch/**\"]\ntypecheck = [\"src/scratch/**\"]";

fn gate(sample: &Sample, expected: i32) -> Value {
    report_with_env(sample, &["gate", "--changed"], expected, &[])
}

fn rungs(doc: &Value) -> &[Value] {
    &doc["rungs"].as_array().expect("rungs")[..2]
}

/// A changed source that no unit checked, such as a file no module declares, passes both rungs
/// when a waiver names it, and the report says which rule left it unchecked.
#[test]
fn a_waived_source_that_no_unit_checked_needs_no_pass() {
    let sample = waiving(SCRATCH);
    sample.write("src/scratch/tool.rs", "pub fn tool() {}\n");
    let doc = gate(&sample, 0);
    let waived = json!([{"path": "src/scratch/tool.rs", "rule": "src/scratch/**"}]);
    for rung in rungs(&doc) {
        assert_eq!(rung["status"], "passed", "{doc:#}");
        assert_eq!(rung["details"]["waived"], waived, "{rung:#}");
        assert!(!rung.to_string().contains("FG9016"), "{rung:#}");
    }
    let out = sample.run_env(&["gate", "--changed"], &[crate::common::LIGHT_JOBS]);
    let said = crate::common::stdout(&out);
    for rung in ["lint", "typecheck"] {
        let line =
            format!("{rung} · intentionally unchecked 1 (src/scratch/tool.rs via src/scratch/**)");
        assert!(said.contains(&line), "{line}: {said}");
    }
}

/// A waiver answers only for the paths it names: an unwaived source changed beside it is the only
/// one FG9016 names.
#[test]
fn an_unwaived_source_beside_a_waived_one_still_needs_a_pass() {
    let sample = waiving(SCRATCH);
    sample.write("src/scratch/tool.rs", "pub fn tool() {}\n");
    sample.write("src/orphan.rs", "pub fn orphan() {}\n");
    let doc = gate(&sample, 3);
    for rung in rungs(&doc) {
        assert_eq!(rung["status"], "could-not-run", "{doc:#}");
        let diagnostics = rung["details"]["diagnostics"].to_string();
        assert!(diagnostics.contains("FG9016"), "{rung:#}");
        assert!(diagnostics.contains("src/orphan.rs"), "{rung:#}");
        assert!(!diagnostics.contains("src/scratch/tool.rs"), "{rung:#}");
        assert_eq!(rung["details"]["waived"][0]["path"], "src/scratch/tool.rs");
    }
}

/// A file a unit checked is proved, not waived, even when a waiver also names it.
#[test]
fn a_checked_source_is_never_reported_as_waived() {
    let sample = waiving("lint = [\"src/child.rs\"]");
    sample.write("src/child.rs", "pub fn child() { /* changed */ }\n");
    let doc = gate(&sample, 0);
    for rung in rungs(&doc) {
        assert_eq!(rung["status"], "passed", "{doc:#}");
        assert!(rung["details"]["waived"].is_null(), "{rung:#}");
    }
}

/// A waiver never hides a finding: the units still run over a waived file and fail the rung.
#[test]
fn a_finding_in_a_waived_file_still_fails_the_rung() {
    let sample = waiving("lint = [\"src/*.rs\"]\ntypecheck = [\"src/*.rs\"]");
    let root = sample.dir.path();
    fs::write(root.join("src/lib.rs"), "mod child;\n// bad-type\n").unwrap();
    let doc = gate(&sample, 1);
    assert_eq!(rungs(&doc)[0]["status"], "failed", "{doc:#}");
}
