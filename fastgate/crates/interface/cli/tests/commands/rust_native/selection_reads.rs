//! How often a gate asks Cargo for the crate graph its selection widens through.

use super::{LIB, fs, project, report_with_env};
use crate::common::fixture;

/// The gate worker's `cargo metadata` calls for a gate over two changed files, with Cargo
/// answering, or failing every metadata call when `fail`.
fn gate_reads(fail: bool) -> usize {
    let sample = project();
    let root = sample.dir.path();
    // Two changed files, so neither rung settles without the Cargo graph.
    fs::write(root.join("src/lib.rs"), format!("{LIB}// edit\n")).unwrap();
    fs::write(root.join("src/child.rs"), "pub fn child() { /* edit */ }\n").unwrap();
    let log = sample.home.path().join("metadata-calls");
    let exit = if fail { "exit 1" } else { ":" };
    // A worker's command line names the file that holds its plan.
    let shim = format!(
        "if [ \"$1\" = metadata ]; then\n\
         plan=$(tr '\\0' '\\n' < /proc/$PPID/cmdline | sed -n '/^__run$/{{n;p;q;}}')\n\
         [ -n \"$plan\" ] && grep -q '\"worker\":\"gate\"' \"$plan\" && echo gate >> {log:?}\n\
         {exit}\nfi"
    );
    let path = fixture::cargo_shim(sample.home.path(), &shim);
    let doc = report_with_env(&sample, &["gate", "--changed"], 0, &[("PATH", &path)]);
    let rungs = doc["rungs"].as_array().unwrap();
    assert!(
        rungs.iter().all(|rung| rung["status"] == "passed"),
        "{doc:#}"
    );
    fs::read_to_string(log).unwrap_or_default().lines().count()
}

#[test]
fn a_gate_selects_its_lint_and_typecheck_rungs_from_one_cargo_graph_read() {
    // The worker selects lint and typecheck from one Git snapshot and reads the graph once for
    // both. Once a process ran, each rung checks its selection again, which reads the tree anew:
    // the lint rung after its own Clippy, and the typecheck rung because lint's Clippy ran after
    // its work was chosen.
    assert_eq!(gate_reads(false), 3);
}

#[test]
fn a_failed_cargo_answer_is_shared_by_both_rungs_too() {
    // Cargo answered, if only with a failure, so the second rung takes the same answer.
    assert_eq!(gate_reads(true), 3);
}
