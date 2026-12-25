//! A target may set a tool's width itself, such as `CARGO_BUILD_JOBS`, and its launch lowers what is
//! more than the run was granted. Its pass is keyed by what the target asks for, so the starter, the
//! coordinator and every worker, however wide, mean the same pass.

use super::super::rust::{project_of, run_targets};
use crate::common::{RUN_MEMORY, Sample, assert_reused, commit, target, write};
use serde_json::Value;
use std::fs;

/// One check of each kind that can set a width, each red while `.git/fail` stands.
const KINDS: [&str; 4] = ["app.capped", "app.files", "app.unit", "app.whole"];

/// Its variables ask for more than any machine grants.
const APP: &str = "\
language: rust
paths: ['**']
lint: false
format: false
typecheck: false
env:
  CARGO_BUILD_JOBS: '4096'
  RUST_TEST_THREADS: '4096'
  CMAKE_BUILD_PARALLEL_LEVEL: '4096'
  CTEST_PARALLEL_LEVEL: '4096'
test:
  unit: { programs: [lib] }
custom:
  capped: { type: test, run: [sh, check], reads: [], parallel: true }
  files: { type: test, run: [sh, check, '{file}'], each: ['src/*.rs'], reads: [] }
  whole: { type: test, run: [sh, check], reads: [] }
";

const SOURCE: &str = "#[test]\nfn stands() {\n    \
assert!(!std::path::Path::new(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/.git/fail\")).exists());\n}\n";

fn project() -> Sample {
    let project = project_of(&[("boundaries/app.yaml", APP)], SOURCE);
    let root = project.dir.path();
    write(root, "check", "[ ! -e .git/fail ]\n");
    commit(root, "a check for the commands");
    project
}

/// The report of a run of every kind with `args`, which ends with `exit`.
#[track_caller]
fn run(project: &Sample, args: &[&str], exit: i32) -> Value {
    let (ended, report) = run_targets(project, args, &KINDS, &[RUN_MEMORY]);
    assert_eq!(ended, exit, "{args:?}: {report}");
    report
}

/// The report of a green run of every kind with `args`, which takes its share of one thread.
#[track_caller]
fn narrow(project: &Sample, args: &[&str]) -> Value {
    let run = "exec env -u FASTGATE_LEASE \"$0\" run --json \"$@\" > .git/report";
    let grant = ["queue", "exec", "--threads", "1", "--memory", "4GiB"];
    let mut command = project.kept_command();
    command
        .envs([RUN_MEMORY])
        .args(grant)
        .args(["--", "sh", "-c", run]);
    command.arg(env!("CARGO_BIN_EXE_fastgate"));
    let out = command.args(args).args(KINDS).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let report = fs::read(project.dir.path().join(".git/report")).unwrap();
    serde_json::from_slice(&report).unwrap()
}

#[test]
fn a_target_that_sets_its_own_width_has_one_key_on_every_grant() {
    let project = project();
    // Alone, each target gets the whole machine.
    for name in KINDS {
        let (exit, report) = run_targets(&project, &[], &[name], &[RUN_MEMORY]);
        assert_eq!(exit, 0, "{report}");
    }
    // Each worker looks the pass up itself, on a narrower share than the one that stored it.
    let workers = narrow(&project, &["--cache-shadow"]);
    for name in KINDS {
        let shadow = &target(&workers, name)["shadow"];
        assert_eq!(shadow["would_reuse"], true, "{name}: {workers}");
    }
    // The starter has no grant at all.
    let starter = run(&project, &[], 0);
    assert_reused(&starter, &KINDS);
    assert!(!super::a_worker_ran(&starter), "{starter}");
}

/// The coordinator ends the passes of a red run that looked for none.
#[test]
fn a_red_run_that_looked_for_no_pass_ends_the_pass_of_a_target_with_its_own_width() {
    let project = project();
    run(&project, &[], 0);
    write(project.dir.path(), ".git/fail", "");
    run(&project, &["--no-cache", "--no-fail-fast"], 1);
    fs::remove_file(project.dir.path().join(".git/fail")).unwrap();
    let after = run(&project, &[], 0);
    for name in KINDS {
        assert!(target(&after, name)["reused"].is_null(), "{name}: {after}");
    }
}
