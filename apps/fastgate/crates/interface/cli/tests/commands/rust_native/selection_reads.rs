//! How often a gate asks Cargo for the crate graph its selection widens through.

use super::{LIB, fs, project, report_with_env};
use crate::common::fixture;

#[test]
fn a_gate_selects_its_lint_and_typecheck_rungs_from_one_cargo_graph_read() {
    let sample = project();
    let root = sample.dir.path();
    // Two changed files, so neither rung settles without the Cargo graph.
    fs::write(root.join("src/lib.rs"), format!("{LIB}// edit\n")).unwrap();
    fs::write(root.join("src/child.rs"), "pub fn child() { /* edit */ }\n").unwrap();
    let log = sample.home.path().join("metadata-calls");
    let shim = format!(
        "if [ \"$1\" = metadata ]; then\n\
         tr '\\0' ' ' < /proc/$PPID/cmdline | grep -q '\"worker\":\"gate\"' && echo gate >> {log:?}\n\
         exit 1\nfi"
    );
    let path = fixture::cargo_shim(sample.home.path(), &shim);
    let doc = report_with_env(&sample, &["gate", "--changed"], 0, &[("PATH", &path)]);
    let rungs = doc["rungs"].as_array().unwrap();
    assert!(
        rungs.iter().all(|rung| rung["status"] == "passed"),
        "{doc:#}"
    );
    // The worker selects lint and typecheck from one Git snapshot and reads the graph once for
    // both, then checks each rung's selection again after it ran, which reads the tree anew.
    let calls = fs::read_to_string(log).unwrap_or_default();
    assert_eq!(calls.lines().count(), 3, "{doc:#}");
}
