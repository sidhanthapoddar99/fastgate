//! A run of several Rust targets decides reuse once, before any worker starts: a target that
//! reuses its pass starts no worker, so a fully reused run reports a width of 0, while an edited
//! target in the same run still goes to a worker and runs fresh. Because `PWD` is stripped before
//! admission, even a run whose `PWD` names another folder still reuses in the coordinator.

mod look_first;
#[cfg(target_os = "linux")]
mod own_widths;
mod plan;
mod refusals;

use super::rust::run_targets;
use crate::common::cargo::{generate_lockfile, write_crate, write_workspace};
use crate::common::{Sample, assert_reused, commit, target};
use serde_json::Value;
use std::fs;

const NAMES: [&str; 3] = ["alpha", "beta", "gamma"];

/// A committed workspace of three crates, each a declared Rust target whose one case appends its
/// crate's name to a file Git never lists, so the file says which targets really ran.
fn workspace() -> Sample {
    workspace_with(|_| String::new())
}

/// The workspace, with the settings `extra` gives each target added to its table. One target of it
/// always builds alone, whatever the build folder holds, so a test says which build makes a pass.
fn workspace_with(extra: impl Fn(&str) -> String) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let mut config = "[rust]\none-target = 'alone'\n".to_owned();
    for name in NAMES {
        config.push_str(&format!(
            "[boundary.{name}-src]\npaths = ['{name}/**', '**/Cargo.toml']\n[target.{name}]\nboundary = '{name}-src'\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n\
             budget = '30s'\ncache-inputs = 'declared'\n{}",
            extra(name)
        ));
    }
    crate::common::write_test_project(root.join("fastgate.toml"), config).unwrap();
    write_workspace(
        root,
        &[("alpha", "", ""), ("beta", "", ""), ("gamma", "", "")],
    );
    for name in NAMES {
        write_crate(root, name, "", &counted(name));
    }
    fs::write(root.join(".gitignore"), "/target\nnode_modules/\n").unwrap();
    generate_lockfile(root);
    commit(root, "coordinator reuse fixture");
    sample
}

/// The library of crate `name`, whose one case also fails while `.git/fail-<name>` exists, a file no
/// key holds.
fn counted(name: &str) -> String {
    format!(
        "#[test]\nfn counted() {{\n    use std::io::Write;\n    let path = concat!(env!(\
         \"CARGO_MANIFEST_DIR\"), \"/../.git/executions\");\n    let mut file = std::fs::\
         OpenOptions::new().create(true).append(true).open(path).unwrap();\n    \
         file.write_all(b\"{name}\\n\").unwrap();\n    let fail = concat!(env!(\"CARGO_MANIFEST_DIR\"), \
         \"/../.git/fail-{name}\");\n    assert!(!std::path::Path::new(fail).exists());\n}}\n"
    )
}

/// The targets that ran a case so far, one entry per run of one.
fn executions(project: &Sample) -> Vec<String> {
    let path = project.dir.path().join(".git/executions");
    let text = fs::read_to_string(path).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

/// A run of every target with `env` added, started as a shell in the fixture starts it: with
/// `PWD` naming the folder it runs in.
fn run_all(project: &Sample, env: &[(&str, &str)]) -> Value {
    let (exit, report) = run_in_shell(project, &[], env);
    assert_eq!(exit, 0, "{report}");
    report
}

/// The exit and report of a run of every target with `extra` arguments and `env`, with `PWD`
/// naming the folder it runs in.
fn run_in_shell(project: &Sample, extra: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
    let root = project.dir.path().to_str().expect("a UTF-8 fixture path");
    let mut env = env.to_vec();
    env.push(("PWD", root));
    run_targets(project, extra, &NAMES, &env)
}

/// Checks that only `fresh` ran a case in the run that `report` describes, one each and with no pass
/// reused, and that each other target reused its pass. `ran` lists the cases that ran.
fn assert_only_ran(report: &Value, ran: &[String], fresh: &[&str]) {
    let mut ran = ran.to_vec();
    ran.sort_unstable();
    assert_eq!(ran, fresh, "{report}");
    for name in fresh {
        let row = target(report, name);
        assert!(row["reused"].is_null(), "{name}: {report}");
    }
    let others: Vec<&str> = NAMES.into_iter().filter(|n| !fresh.contains(n)).collect();
    assert_reused(report, &others);
}

/// Runs every target with `env`, and checks that only `fresh`, in the order of their names, ran.
fn ran_fresh(project: &Sample, env: &[(&str, &str)], fresh: &[&str]) -> Value {
    let before = executions(project).len();
    let report = run_all(project, env);
    assert_only_ran(&report, &executions(project)[before..], fresh);
    report
}

/// Runs every target with `env`, and checks that the coordinator decided the reuse of them all: no
/// worker started.
fn fully_reused(project: &Sample, env: &[(&str, &str)]) -> Value {
    let report = ran_fresh(project, env, &[]);
    assert!(!a_worker_ran(&report), "{report}");
    report
}

/// Whether a worker started for some target of `report`: a worker reports the width it
/// reserved, so a run where none started used none.
fn a_worker_ran(report: &Value) -> bool {
    report["width"].as_u64().is_some_and(|width| width > 0)
}

#[test]
fn a_fully_reused_run_starts_no_worker_and_an_edited_target_still_runs_fresh() {
    let project = workspace();
    let first = run_all(&project, &[]);
    assert_eq!(executions(&project).len(), 3, "{first}");

    let report = fully_reused(&project, &[]);
    for name in NAMES {
        assert_eq!(target(&report, name)["reused"]["passed"], 1, "{report}");
    }
    assert_eq!(report["cases"]["passed"], 3, "{report}");

    // `PWD` is stripped before admission, so a `PWD` that names another folder still reuses
    // directly in the coordinator without starting workers.
    let before = executions(&project).len();
    let (exit, other_pwd) = run_targets(&project, &[], &NAMES, &[("PWD", "/")]);
    assert_eq!(exit, 0, "{other_pwd}");
    assert_only_ran(&other_pwd, &executions(&project)[before..], &[]);
    assert!(!a_worker_ran(&other_pwd), "{other_pwd}");

    let edited = format!("{}// edited\n", counted("gamma"));
    fs::write(project.dir.path().join("gamma/src/lib.rs"), edited).unwrap();
    let edited = ran_fresh(&project, &[], &["gamma"]);
    assert_eq!(target(&edited, "gamma")["status"], "passed", "{edited}");
    assert!(a_worker_ran(&edited), "{edited}");
}

/// A worker keys a target by the very environment the coordinator looks it up with, in either
/// environment mode, also when the target's own locale replaces fastgate's fixed `LC_ALL`.
#[test]
fn a_workers_pass_has_the_key_the_coordinator_asks_for_in_either_environment_mode() {
    for mode in ["inherit", "strict"] {
        let project = workspace_with(|name| {
            let cache = if name == "gamma" {
                format!("[cache]\nenv-mode = '{mode}'\n")
            } else {
                String::new()
            };
            format!("env = {{ LANG = 'C' }}\n{cache}")
        });
        run_all(&project, &[]);
        assert_eq!(executions(&project).len(), 3, "{mode}");
        fully_reused(&project, &[]);
    }
}
