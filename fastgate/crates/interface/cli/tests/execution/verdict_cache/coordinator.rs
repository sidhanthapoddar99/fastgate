//! A run of several Rust targets decides reuse once, before any worker starts: a target that
//! reuses its pass starts no worker, so a fully reused run reports a width of 0, while an edited
//! target in the same run still goes to a worker and runs fresh. Because `PWD` is stripped before
//! admission, even a run whose `PWD` names another folder still reuses in the coordinator.

mod plan;
mod refusals;

use super::rust::{Project, run_targets};
use crate::common::{self, Sample};
use serde_json::Value;
use std::fs;

const NAMES: [&str; 3] = ["alpha", "beta", "gamma"];

/// A committed workspace of three crates, each a declared Rust target whose one case appends its
/// crate's name to a file Git never lists, so the file says which targets really ran.
fn workspace() -> Project {
    workspace_with(|_| String::new())
}

/// The workspace, with the settings `extra` gives each target added to its table.
fn workspace_with(extra: impl Fn(&str) -> String) -> Project {
    let sample = Sample::new();
    let root = sample.dir.path();
    let mut config = String::new();
    for name in NAMES {
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n\
             budget = '30s'\ncache-inputs = 'declared'\n{}",
            extra(name)
        ));
        write_crate(root, name, "");
    }
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['alpha', 'beta', 'gamma']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\nnode_modules/\n").unwrap();
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "coordinator reuse fixture"]);
    Project::new(sample)
}

/// Writes crate `name`, whose one case also fails while `.git/fail-<name>` exists, a file no key
/// holds.
fn write_crate(root: &std::path::Path, name: &str, note: &str) {
    let folder = root.join(name);
    fs::create_dir_all(folder.join("src")).unwrap();
    fs::write(
        folder.join("Cargo.toml"),
        format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n"),
    )
    .unwrap();
    let source = format!(
        "#[test]\nfn counted() {{\n    use std::io::Write;\n    let path = concat!(env!(\
         \"CARGO_MANIFEST_DIR\"), \"/../.git/executions\");\n    let mut file = std::fs::\
         OpenOptions::new().create(true).append(true).open(path).unwrap();\n    \
         file.write_all(b\"{name}\\n\").unwrap();\n    let fail = concat!(env!(\"CARGO_MANIFEST_DIR\"), \
         \"/../.git/fail-{name}\");\n    assert!(!std::path::Path::new(fail).exists());\n}}\n{note}"
    );
    fs::write(folder.join("src/lib.rs"), source).unwrap();
}

/// The targets that ran a case so far, one entry per run of one.
fn executions(project: &Project) -> Vec<String> {
    let path = project.sample.dir.path().join(".git/executions");
    let text = fs::read_to_string(path).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

/// A run of every target with `env` added, started as a shell in the fixture starts it: with
/// `PWD` naming the folder it runs in.
fn run_all(project: &Project, env: &[(&str, &str)]) -> Value {
    let (exit, report) = run_in_shell(project, &[], env);
    assert_eq!(exit, 0, "{report}");
    report
}

/// The exit and report of a run of every target with `extra` arguments and `env`, with `PWD`
/// naming the folder it runs in.
fn run_in_shell(project: &Project, extra: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
    let root = project
        .sample
        .dir
        .path()
        .to_str()
        .expect("a UTF-8 fixture path");
    let mut env = env.to_vec();
    env.push(("PWD", root));
    run_targets(project, extra, &NAMES, &env)
}

fn row<'a>(report: &'a Value, name: &str) -> &'a Value {
    let rows = report["targets"].as_array().expect("target rows");
    rows.iter()
        .find(|row| row["name"] == name)
        .expect("the target's row")
}

fn reused(report: &Value, name: &str) -> bool {
    let row = row(report, name);
    row["reused"]["origin"].is_string() && row["cache"]["state"] == "reused"
}

/// Reruns with `env` until one run reuses every target. A verification sample may run one fresh
/// first.
fn fully_reused(project: &Project, env: &[(&str, &str)]) -> Value {
    let mut last = Value::Null;
    for _ in 0..5 {
        let before = executions(project).len();
        let report = run_all(project, env);
        if executions(project).len() == before {
            return report;
        }
        last = report;
    }
    panic!("the unchanged targets never all reused their passes: {last}");
}

/// Whether a worker started for some target of `report`: a worker reports the width it
/// reserved, so a run where none started used none.
fn a_worker_ran(report: &Value) -> bool {
    report["width"].as_u64().is_some_and(|width| width > 0)
}

/// Checks that each of `names` reused its pass, unless the decision drew it for a verification
/// sample, which runs fresh in its worker. `ran` lists the targets that ran a case in that run.
fn reused_unless_sampled(report: &Value, names: &[&str], ran: &[String]) {
    for name in names {
        let sampled = row(report, name)["cache"]["state"] == "sampled";
        assert_eq!(reused(report, name), !sampled, "{name}: {report}");
        let fresh = ran.iter().any(|ran| ran == name);
        assert_eq!(fresh, sampled, "{ran:?} {report}");
    }
}

#[test]
fn a_fully_reused_run_starts_no_worker_and_an_edited_target_still_runs_fresh() {
    let project = workspace();
    let first = run_all(&project, &[]);
    assert_eq!(executions(&project).len(), 3, "{first}");

    let report = fully_reused(&project, &[]);
    for name in NAMES {
        assert!(reused(&report, name), "{name}: {report}");
        assert_eq!(row(&report, name)["reused"]["passed"], 1, "{report}");
    }
    assert!(!a_worker_ran(&report), "{report}");
    assert_eq!(report["cases"]["passed"], 3, "{report}");

    // `PWD` is stripped before admission, so a `PWD` that names another folder still reuses
    // directly in the coordinator without starting workers (unless a verification sample is drawn).
    let before = executions(&project).len();
    let (exit, other_pwd) = run_targets(&project, &[], &NAMES, &[("PWD", "/")]);
    assert_eq!(exit, 0, "{other_pwd}");
    let ran = executions(&project)[before..].to_vec();
    reused_unless_sampled(&other_pwd, &NAMES, &ran);
    if ran.is_empty() {
        assert!(!a_worker_ran(&other_pwd), "{other_pwd}");
    }

    write_crate(project.sample.dir.path(), "gamma", "// edited\n");
    let before = executions(&project).len();
    let edited = run_all(&project, &[]);
    let ran = executions(&project)[before..].to_vec();
    assert!(ran.contains(&"gamma".to_owned()), "{ran:?} {edited}");
    let gamma = row(&edited, "gamma");
    assert!(gamma["reused"].is_null(), "{edited}");
    assert_eq!(gamma["status"], "passed", "{edited}");
    assert!(a_worker_ran(&edited), "{edited}");
    reused_unless_sampled(&edited, &["alpha", "beta"], &ran);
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
        let report = fully_reused(&project, &[]);
        assert!(!a_worker_ran(&report), "{mode}: {report}");
    }
}
