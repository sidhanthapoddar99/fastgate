//! The legacy delta spelling and its root shorthand select the same changes.

use super::{Sample, code, fixture, gate, guard_off, statuses};
use crate::common::{LIGHT_JOBS, git, git_command};
use serde_json::Value;
use std::fs;

const ENV: [(&str, &str); 1] = [LIGHT_JOBS];

/// The fixture with one committed change that the test and typecheck units own.
fn committed_change() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/tsconfig.json"), r#"{"compilerOptions":{}}"#).unwrap();
    git(root, &["commit", "-qam", "change a unit's file"]);
    sample
}

/// Every cache row of every rung, as (rung, decision, why).
/// The document passes the schema `fastgate schema gate` prints, with the mode `delta`.
fn assert_gate_schema(sample: &Sample, doc: &Value) {
    let (schema, out) = sample.json(&["schema", "gate"]);
    assert_eq!(code(&out), 0, "{schema}");
    let validator = jsonschema::validator_for(&schema["schema"]).unwrap();
    let errors: Vec<String> = validator.iter_errors(doc).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:#?}\n{doc}");
}

/// Every file under the home's project cache folders, relative to `cache/`.
#[test]
fn delta_git_and_delta_select_the_same_committed_change() {
    if guard_off() {
        return;
    }
    let sample = committed_change();
    let delta = gate(&sample, &["--delta", "HEAD~1"], 0);
    let (shorthand, out) = sample.json_env(&["--delta-git", "HEAD~1"], &ENV);
    assert_eq!(code(&out), 0, "{shorthand}");
    assert_eq!(shorthand["command"], "gate");
    assert_eq!(shorthand["base"], delta["base"]);
    assert_eq!(statuses(&shorthand), statuses(&delta));
    assert_gate_schema(&sample, &shorthand);
}

#[test]
fn an_unresolved_ref_exits_3_before_any_rung() {
    let sample = committed_change();
    let doc = gate(&sample, &["--delta-git", "no-such-ref"], 3);
    assert_eq!(statuses(&doc), ["not-run"; 4], "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3002", "{doc}");
}

/// A depth-1 clone of the fixture whose `origin/side` forked below the cut, so the clone holds no
/// commit the side branch and `main` share.
fn shallow_clone(sample: &Sample) -> tempfile::TempDir {
    let root = sample.dir.path();
    git(root, &["checkout", "-qb", "side", "HEAD~1"]);
    fs::write(root.join("side.txt"), "side\n").unwrap();
    git(root, &["add", "side.txt"]);
    git(root, &["commit", "-qm", "side"]);
    git(root, &["checkout", "-q", "main"]);
    let parent = tempfile::tempdir().unwrap();
    let url = format!("file://{}", root.display());
    let args = [
        "clone",
        "-q",
        "--depth=1",
        "--no-single-branch",
        &url,
        "clone",
    ];
    assert!(
        git_command(parent.path(), &args)
            .status()
            .unwrap()
            .success()
    );
    parent
}

#[test]
fn a_shallow_clone_without_the_merge_base_exits_3_with_the_command_that_deepens_it() {
    let sample = committed_change();
    let parent = shallow_clone(&sample);
    let clone = parent.path().join("clone");
    let words = ["gate", "--delta-git", "origin/side", "--json"];
    let out = sample.run_in(&clone, &words, &ENV);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(statuses(&doc), ["not-run"; 4], "{doc}");
    let diagnostic = &doc["diagnostics"][0];
    assert_eq!(diagnostic["code"], "FG3012", "{doc}");
    assert_eq!(diagnostic["next"], "git fetch --unshallow", "{doc}");
    assert!(
        diagnostic.to_string().contains("git fetch --deepen=<n>"),
        "{doc}"
    );
    git(&clone, &["fetch", "-q", "--unshallow"]);
    let out = sample.run_in(
        &clone,
        &["plan", "--changed", "origin/side", "--json"],
        &ENV,
    );
    assert_eq!(
        code(&out),
        0,
        "the full history has the merge base: {out:?}"
    );
}
