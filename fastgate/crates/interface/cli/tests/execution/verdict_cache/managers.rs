//! How often one run asks the version managers for the programs that a command may start, and what
//! it does when mise's own answer is not the one that its folders give.

use super::whole::{Project, why};
use crate::common::tools::{TOOL, Tools};
use crate::common::{code, guard_off, stdout, target, write_script};
use serde_json::Value;

fn project() -> Project {
    Project::command("[target.t]\nrunner = 'command'\ncommand = ['true']\n")
}

/// One green run, which must end in `state`.
#[track_caller]
fn runs(project: &Project, tools: &Tools, state: &str) -> Value {
    tools.start_count();
    let mut command = project.sample.kept_command();
    command.env("PATH", &tools.path);
    let out = command.args(["run", "--json", "t"]).output().unwrap();
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let cache = &target(&report, "t")["cache"];
    assert_eq!(cache["state"], state, "{cache:#}");
    report
}

/// Three questions tell a run that reuses its pass what it needs: one for mise's folders, and one
/// each for rustup's `cargo` and `rustc`. A run that stores a pass asks mise for each program once,
/// after its command.
#[test]
fn an_unchanged_run_asks_each_question_once_and_mise_only_for_its_folders() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new().with_rustup());
    for name in ["node", "npm"] {
        tools.stand_in(name);
    }
    let asked = |tool: &str, words: &str| tools.count(tool, words);

    runs(&project, &tools, "fresh");
    project.write("data/input.txt", "two");
    runs(&project, &tools, "fresh");
    let mise = tools.read("mise");
    for name in ["node", "npm", TOOL] {
        assert_eq!(asked("mise", &format!("which {name}")), 1, "{mise}");
    }
    // Once for the look before the run, and once for the worker's own before it starts.
    assert_eq!(asked("mise", "bin-paths"), 2, "{mise}");
    let rustup = tools.read("rustup");
    for name in ["cargo", "rustc"] {
        assert_eq!(asked("rustup", &format!("which {name}")), 3, "{rustup}");
    }

    runs(&project, &tools, "reused");
    assert_eq!(tools.read("mise"), "bin-paths\n");
    let rustup = tools.read("rustup");
    assert_eq!(rustup.lines().count(), 2, "{rustup}");
    for name in ["cargo", "rustc"] {
        assert_eq!(asked("rustup", &format!("which {name}")), 1, "{rustup}");
    }
}

/// A mise that finds one program in another way than through its folders gets no pass, because the
/// next run could not tell when that program changes.
#[test]
fn a_mise_that_disagrees_with_its_folders_for_one_program_stores_no_pass() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    let other = tools.dir().join("two").join(TOOL).display().to_string();
    let says = format!("says-{TOOL}");
    tools.write(&says, &format!("{other}\n"));
    for _ in 0..2 {
        let report = runs(&project, &tools, "fresh");
        let why = why(&report);
        for part in [format!("mise which {TOOL}"), other.clone()] {
            assert!(why.contains(&part), "{part}: {why}");
        }
    }

    std::fs::remove_file(tools.dir().join(says)).unwrap();
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
}

/// Another release of mise could find programs in another way, so it is part of the key, also when
/// only its stand-ins are on the search path.
#[test]
fn another_mise_program_makes_a_stored_pass_miss() {
    if guard_off() {
        return;
    }
    let project =
        Project::command("[target.t]\nrunner = 'command'\ncommand = ['sh', '-c', 'true']\n");
    for hidden in [false, true] {
        let mut tools = Tools::new();
        if hidden {
            let dir = tools.dir().display().to_string();
            tools.path = tools.path.replace(&format!("{dir}/bin:"), "");
        }
        runs(&project, &tools, "fresh");
        runs(&project, &tools, "reused");
        let mise = tools.dir().join("bin/mise");
        let newer = std::fs::read_to_string(&mise).unwrap() + "# a newer release\n";
        write_script(&mise, &newer);
        runs(&project, &tools, "fresh");
        runs(&project, &tools, "reused");
    }
}
