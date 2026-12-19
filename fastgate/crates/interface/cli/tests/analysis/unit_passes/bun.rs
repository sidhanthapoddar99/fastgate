//! `bun check` keeps its state for `fastgate run` and its kin, and a gate checks with none: a pass
//! checked with state never answers a gate, a gate's own full pass answers the next gate, and a
//! gate's failure clears the pass checked with state.

use super::Project;
use crate::common::{commit, guard_off, stdout};
use std::fs;

/// Logs `warm` or `cold` for each check in `.git/bun.calls`, and fails while `.git/fail` is there,
/// which no key holds: so a check with state and one without can disagree on the same inputs.
const BUN: &str = r#"
if [ "$1" = "--version" ]; then echo '1.5.0'; exit 0; fi
files() { printf '%s\n' 'bundled:///libs/lib.es5.d.ts' "$PWD/a.ts"; }
case "$*" in *--listFilesOnly*) files; echo '✓ No type errors in 0 files [1ms]' >&2; exit 0 ;; esac
case "$*" in *--incremental*) echo warm >> ../.git/bun.calls ;; *) echo cold >> ../.git/bun.calls ;; esac
if [ -e ../.git/fail ]; then
  echo 'a.ts(1,1): error TS2322: wrong type'
  files
  echo 'Found 1 error in 1 file, checked 1 file [1ms]' >&2
  exit 1
fi
files
echo '✓ No type errors in 1 file [1ms]' >&2
"#;

fn project() -> Project {
    let project = Project::new();
    let config = crate::common::project_text(project.root().join("fastgate.toml")).unwrap();
    let unit = "[target.bun]\nrung = 'typecheck'\nlauncher = ['sh']\nrunner = 'bun-check'\nroot = 'web'\n\
                executable = './bun'\nversion = '1.5.0'\nproject-file = 'tsconfig.json'\nreads = ['web/**']\n";
    project.write(
        "fastgate.toml",
        &crate::common::bounded(format!("{config}{unit}")),
    );
    project.write("web/bun", BUN);
    commit(project.root(), "bun check");
    project.write("web/a.ts", "export const a = 2\n");
    project
}

/// The checks Bun made, each `warm` or `cold`.
fn calls(project: &Project) -> Vec<String> {
    let calls = fs::read_to_string(project.root().join(".git/bun.calls")).unwrap_or_default();
    calls.lines().map(str::to_owned).collect()
}

fn gate(project: &Project) -> (String, Option<i32>) {
    let out = project.run(&["gate", "--changed"]);
    (stdout(&out), out.status.code())
}

#[test]
fn a_gate_checks_with_no_state_and_reuses_only_its_own_full_pass() {
    if guard_off() {
        return;
    }
    let project = project();
    project.settled("bun", "a run with state");
    assert_eq!(calls(&project), ["warm"]);
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(
        calls(&project),
        ["warm", "cold"],
        "the pass with state never answers a gate: {text}"
    );
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(
        calls(&project),
        ["warm", "cold"],
        "the gate's own pass answers it: {text}"
    );
    assert!(text.contains("bun reused from "), "{text}");
}

#[test]
fn a_gate_failure_clears_the_pass_checked_with_state() {
    if guard_off() {
        return;
    }
    let project = project();
    project.settled("bun", "a run with state");
    project.write(".git/fail", "");
    let (text, exit) = gate(&project);
    assert_eq!(exit, Some(1), "{text}");
    assert_eq!(calls(&project), ["warm", "cold"]);
    // A full check found what the state's check passed: that pass is gone, so the next run checks.
    let (doc, exit) = project.check("bun");
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(calls(&project), ["warm", "cold", "warm"], "{doc}");
}
