//! A step starts in the environment it inherits, not in its target's. When the target's own `env`
//! sets a variable that decides what the step finds, such as `PATH`, `NODE_PATH` or `HOME`, the
//! key must look where the step looks.

use super::whole::{COMMAND, Project, why};
use crate::common::document;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const SYSTEM: &str = "/usr/bin:/bin";

/// `t` with its own `env` line `own`, needing the step `s` whose command is `step`.
fn stepped(own: &str, step: &str) -> String {
    format!("{COMMAND}env = {{ {own} }}\nneeds = ['s']\n[step.s]\ncommand = {step}\n")
}

/// A folder outside the checkout that everybody may search.
fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a folder");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).expect("searchable");
    dir
}

fn tool(dir: &Path, exit: u8) {
    crate::common::write_script(&dir.join("tool"), &format!("#!/bin/sh\nexit {exit}\n"));
}

/// Runs `t` with `env` around fastgate, and returns the report, its exit code and whether the
/// test started.
fn run(project: &Project, env: &[(&str, &str)]) -> (Value, i32, bool) {
    let before = project.ran();
    let mut command = project.sample.kept_command();
    command
        .args(["run", "--json", "t"])
        .envs(env.iter().copied());
    let (report, exit) = document(&command.output().expect("the binary runs"));
    (report, exit, project.ran() > before)
}

#[test]
fn a_step_program_counts_where_the_steps_own_search_path_finds_it() {
    let (inherited, own) = (folder(), folder());
    for dir in [inherited.path(), own.path()] {
        tool(dir, 0);
    }
    let path = format!("{}:{SYSTEM}", inherited.path().display());
    let config = format!("PATH = '{}:{SYSTEM}'", own.path().display());
    let project = Project::command(&stepped(&config, "['tool']"));
    let env = [("PATH", path.as_str())];
    let (report, exit, ran) = run(&project, &env);
    assert!(exit == 0 && ran, "{report}");
    let (report, exit, ran) = run(&project, &env);
    assert!(exit == 0 && !ran, "the same files reuse the pass: {report}");
    // Only the program the step finds changes; neither search path does.
    tool(inherited.path(), 1);
    let (report, exit, _) = run(&project, &env);
    assert_ne!(
        exit, 0,
        "a pass made with another step program was reused: {report}"
    );
}

#[test]
fn a_step_program_only_on_the_steps_own_search_path_keeps_its_pass() {
    let (inherited, own) = (folder(), folder());
    tool(inherited.path(), 0);
    let path = format!("{}:{SYSTEM}", inherited.path().display());
    let config = format!("PATH = '{}:{SYSTEM}'", own.path().display());
    let project = Project::command(&stepped(&config, "['tool']"));
    let env = [("PATH", path.as_str())];
    let (report, exit, ran) = run(&project, &env);
    assert!(exit == 0 && ran, "{report}");
    let (report, exit, ran) = run(&project, &env);
    assert!(
        exit == 0 && !ran,
        "the step finds its program, so the pass holds: {report}"
    );
}

#[test]
fn a_module_folder_outside_the_checkout_that_only_the_step_inherits_runs_fresh() {
    let beside = folder();
    let beside = beside.path().to_str().expect("a plain path");
    for name in ["PYTHONPATH", "NODE_PATH"] {
        let project = Project::command(&stepped(&format!("{name} = 'data'"), "['true']"));
        for _ in 0..2 {
            let (report, exit, ran) = run(&project, &[(name, beside)]);
            assert!(exit == 0 && ran, "{name}: {report}");
            assert!(why(&report).contains(name), "{name}: {report}");
        }
    }
}

#[test]
fn the_settings_a_step_reads_in_the_home_it_inherits_count() {
    let own = folder();
    let config = format!("HOME = '{}'", own.path().display());
    let project = Project::command(&stepped(&config, "['git', '--version']"));
    let home = project.sample.home.path().join("fastgate");
    project.fresh_once("the first run");
    let settings = home.join(".gitconfig");
    fs::write(&settings, "").expect("written");
    project.fresh_once("the step's git has settings now");
    fs::write(&settings, "# more\n").expect("written");
    project.fresh_once("the settings the step's git reads changed");
}
