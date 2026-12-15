//! A gate binds its selection again once typecheck ends and before its tests start.

use super::{fixture, gate, statuses};
use crate::common::guard_off;
use std::fs;

/// Staging a changed file while typecheck runs moves no file a checker watches, but the gate's
/// selection is bound to the index too, so the tests never start.
#[test]
fn an_index_change_while_typecheck_runs_stops_the_gate_before_its_tests() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let tsc = fs::read_to_string(root.join("app/tsc")).unwrap();
    let mark = "echo check >> \"$top/.git/tsc.checks\"\n";
    assert!(tsc.contains(mark), "{tsc}");
    let staging = format!("{mark}git -C \"$top\" add app/a.ts\n");
    fs::write(root.join("app/tsc"), tsc.replace(mark, &staging)).unwrap();
    fs::write(root.join("app/a.ts"), "export const value = 2;\n").unwrap();
    let doc = gate(&sample, &["--changed"], 3);
    assert_eq!(
        statuses(&doc)[1..],
        ["passed", "not-run", "not-run"],
        "{doc}"
    );
    let said = doc["diagnostics"][0]["cause"].as_str().unwrap_or_default();
    assert!(said.contains("changed before its test rung"), "{doc}");
}
