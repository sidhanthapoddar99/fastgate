//! `except` of a boundary's type check, and its `lint: false`, waive only a rung's proof for the
//! paths that they name. They never stop a check from being selected, and a selected check that fails
//! still turns the gate red.

use super::{APP, PASSES, app_with, commit, fixture, gate, git, guard_off, statuses};
use crate::common::{LIGHT_JOBS, Sample, stdout};
use serde_json::json;
use std::fs;

/// What the boundary `app` leaves out of its type check, after a command on the same rung.
const WAIVED: &str = r#"  type-script:
    type: typecheck
    run: [/bin/sh, -c, 'test "$(cat app/types.txt)" = pass']
    reads: []
typecheck: { except: [app/scratch/**] }
"#;

/// The gate fixture with [`WAIVED`], whose committed verdicts are `types` and `tests`, so a check
/// fails only when a change selects it.
fn waiving(types: &str, tests: &str) -> Sample {
    let sample = fixture();
    sample.write(APP, &(app_with(PASSES) + WAIVED));
    sample.write("app/types.txt", &format!("{types}\n"));
    sample.write("verdict.txt", &format!("{tests}\n"));
    commit(sample.dir.path(), "waive the scratch folder");
    sample
}

/// Edits the waived TypeScript file, which no native unit checks.
fn edit(sample: &Sample) {
    let root = sample.dir.path();
    fs::create_dir_all(root.join("app/scratch")).unwrap();
    fs::write(root.join("app/scratch/tool.ts"), "export const tool = 1;\n").unwrap();
    git(root, &["add", "app/scratch/tool.ts"]);
}

#[test]
fn a_waived_typescript_edit_still_selects_its_targets_and_their_failure_is_red() {
    if guard_off() {
        return;
    }
    // Nothing changed, so nothing is selected and the failing verdicts stay unread.
    let sample = waiving("fail", "fail");
    let doc = gate(&sample, &["--changed"], 0);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "no-work", "passed"]);

    // The test that the waived file's boundary owns is selected, and its failure is red.
    let sample = waiving("pass", "fail");
    edit(&sample);
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[2], "failed", "{doc:#}");
    assert!(!doc.to_string().contains("FG9016"), "{doc:#}");

    // So is the typecheck rung's command unit, on the very rung the waiver names.
    let sample = waiving("fail", "pass");
    edit(&sample);
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[1], "failed", "{doc:#}");
    let commands = doc["rungs"][1].to_string();
    assert!(commands.contains("app.type-script"), "{doc:#}");
    assert!(!doc.to_string().contains("FG9016"), "{doc:#}");
}

#[test]
fn a_used_waiver_shows_in_the_gate_text_and_json() {
    if guard_off() {
        return;
    }
    let sample = waiving("pass", "pass");
    edit(&sample);
    let doc = gate(&sample, &["--changed"], 0);
    // Ruff lints only `lint.py`, so no lint unit is selected. `lint: false` still says why the
    // TypeScript file needs no lint pass.
    assert_eq!(
        statuses(&doc),
        ["no-work", "passed", "passed", "passed"],
        "{doc:#}"
    );
    let rules = [("lint", "app/**"), ("typecheck", "app/scratch/**")];
    for (rung, (_, rule)) in doc["rungs"].as_array().unwrap().iter().zip(rules) {
        let waived = json!([{"path": "app/scratch/tool.ts", "rule": rule}]);
        assert_eq!(rung["details"]["waived"], waived, "{rung:#}");
    }
    let out = sample.run_env(&["gate", "--changed"], &[LIGHT_JOBS]);
    let said = stdout(&out);
    for (rung, rule) in rules {
        let line = format!("{rung} · intentionally unchecked 1 (app/scratch/tool.ts via {rule})");
        assert!(said.contains(&line), "{line}: {said}");
    }
}
