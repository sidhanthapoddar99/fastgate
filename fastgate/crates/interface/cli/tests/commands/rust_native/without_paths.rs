//! `except` below `lint` or `typecheck` leaves a rung's proof unrequired for the changed sources it
//! names, and nothing else: Clippy still runs, its findings still fail the rung, and a changed source
//! that no `except` names still needs a check's pass.

use super::{UNIT, app, fs, project, report_with_env, set_app};
use crate::common::kinds::kinds;
use crate::common::{Sample, commit};
use serde_json::{Value, json};

/// The fixture whose lint and typecheck are each without one glob, or without none.
fn waiving(lint: Option<&str>, typecheck: Option<&str>) -> Sample {
    let sample = project();
    let except = |glob: Option<&str>| glob.map_or_else(String::new, |glob| format!("'{glob}'"));
    let lint = format!("lint: {{ except: [{}] }}\n", except(lint));
    let typecheck = format!(
        "typecheck: {{ all-targets: true, except: [{}] }}\n",
        except(typecheck)
    );
    set_app(&sample, &app(&[&lint, &typecheck, UNIT]));
    commit(sample.dir.path(), "waive the scratch folder");
    sample
}

const SCRATCH: Option<&str> = Some("src/scratch/**");

fn gate(sample: &Sample, expected: i32) -> Value {
    report_with_env(sample, &["run", "--delta", "HEAD"], expected, &[])
}

fn rungs(doc: &Value) -> Vec<Value> {
    let mut both = kinds(doc);
    both.truncate(2);
    both
}

/// A changed source that no unit checked, such as a file no module declares, passes both rungs
/// when a waiver names it, and the report says which rule left it unchecked.
#[test]
fn a_waived_source_that_no_unit_checked_needs_no_pass() {
    let sample = waiving(SCRATCH, SCRATCH);
    sample.write("src/scratch/tool.rs", "pub fn tool() {}\n");
    let doc = gate(&sample, 0);
    let waived = json!([{"path": "src/scratch/tool.rs", "rule": "src/scratch/**"}]);
    // The lint checks the types on its way, so the typecheck rung has no check of its own to start.
    for (rung, status) in rungs(&doc).iter().zip(["passed", "no_work"]) {
        assert_eq!(rung["status"], status, "{doc:#}");
        assert_eq!(rung["waived"], waived, "{rung:#}");
        assert!(!rung.to_string().contains("FG9016"), "{rung:#}");
    }
    let out = sample.run_env(&["run", "--delta", "HEAD"], &[crate::common::LIGHT_JOBS]);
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
    let sample = waiving(SCRATCH, SCRATCH);
    sample.write("src/scratch/tool.rs", "pub fn tool() {}\n");
    sample.write("src/orphan.rs", "pub fn orphan() {}\n");
    let doc = gate(&sample, 3);
    for rung in rungs(&doc) {
        assert_eq!(rung["status"], "could_not_run", "{doc:#}");
        let diagnostics = rung["diagnostics"].to_string();
        assert!(diagnostics.contains("FG9016"), "{rung:#}");
        assert!(diagnostics.contains("src/orphan.rs"), "{rung:#}");
        assert!(!diagnostics.contains("src/scratch/tool.rs"), "{rung:#}");
        assert_eq!(rung["waived"][0]["path"], "src/scratch/tool.rs");
    }
}

/// A file a unit checked is proved, not waived, even when a waiver also names it.
#[test]
fn a_checked_source_is_never_reported_as_waived() {
    let sample = waiving(Some("src/child.rs"), None);
    sample.write("src/child.rs", "pub fn child() { /* changed */ }\n");
    let doc = gate(&sample, 0);
    for rung in rungs(&doc) {
        assert_eq!(rung["status"], "passed", "{doc:#}");
        assert!(rung["waived"].is_null(), "{rung:#}");
    }
}

/// A waiver never hides a finding: the units still run over a waived file and fail the rung.
#[test]
fn a_finding_in_a_waived_file_still_fails_the_rung() {
    let sample = waiving(Some("src/*.rs"), Some("src/*.rs"));
    let root = sample.dir.path();
    fs::write(root.join("src/lib.rs"), "mod child;\n// bad-type\n").unwrap();
    let doc = gate(&sample, 1);
    assert_eq!(rungs(&doc)[0]["status"], "failed", "{doc:#}");
}
