//! A merge that starts on a project below the main folder of its repository.

use super::{Diverged, MAIN, tip};
use crate::common::{LIGHT_JOBS, code, commit, guard_off};
use fastgate_workspace::config::test_project;

/// The boundary of a project in `tools/sub` whose only test fails.
const NESTED: &str = "paths: ['**']\ncustom:\n  \
                      fails: { type: test, run: [/bin/sh, -c, exit 1], reads: [] }\n";

#[test]
fn the_merge_gates_the_project_it_was_started_on() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let root = diverged.sample.dir.path();
    let nested = root.join("tools/sub");
    test_project::write(
        &nested,
        &[
            ("fastgate.yaml", "merge: { into: main }\n"),
            ("boundaries/sub.yaml", NESTED),
        ],
    );
    commit(root, "a nested project whose test fails");
    let base = tip(root, "main");
    let file = format!("tools/sub/{MAIN}");
    let args = ["merge", "feature", "--config", &file];
    let (doc, out) = diverged.sample.json_env(&args, &[LIGHT_JOBS]);
    assert_eq!(code(&out), 1, "the nested project's gate is red: {doc:#}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3026", "{doc:#}");
    let gated = doc["gate"]["root"].as_str().unwrap_or_default();
    assert!(gated.ends_with("slot-1/tools/sub"), "{doc:#}");
    assert_eq!(tip(root, "main"), base, "main did not move");
}
