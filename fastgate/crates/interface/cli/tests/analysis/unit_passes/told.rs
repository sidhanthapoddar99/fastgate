//! What a person is told about a unit that ran although a pass could have answered it.

use super::{ALL, Project, check_of};
use crate::common::{conforms, document, stdout};
use std::ffi::OsStr;
use std::path::Path;

#[test]
fn why_explains_a_unit_of_the_lint_and_typecheck_rungs() {
    let project = Project::new();
    for unit in ALL {
        let check = check_of(unit);
        let text = stdout(&project.run(&["why", &check]));
        assert!(text.contains("no run of it is recorded"), "{unit}: {text}");
        project.settled(unit, "the first check");
        let text = stdout(&project.run(&["why", &check]));
        assert!(text.contains("cache: the action, tools"), "{unit}: {text}");
        assert!(text.contains("origin run "), "{unit}: {text}");
        let (doc, exit) = document(&project.run(&["why", &check, "--json"]));
        assert_eq!(exit, 0, "{unit}: {doc:#}");
        conforms(&project.sample, &["why"], &doc);
        assert_eq!(doc["cache"]["state"], "reused", "{unit}: {doc:#}");
    }
}

/// One line for each reason, with the names of the units that share it.
#[test]
fn a_gate_says_why_a_unit_ran() {
    let project = Project::new();
    project.run(&["gate", "--all"]);
    project.write("app/a.py", "a = 3\n");
    let text = stdout(&project.run(&["gate", "--all"]));
    let line = "  py.typecheck ran: there is no matching verified pass (changed: files). ";
    assert!(text.contains(line), "{text}");
    assert!(text.contains("  ts.typecheck reused from "), "{text}");
}

/// The first gate in a new worktree runs every unit when the shell there has another `PATH`, and
/// one line says so for all of them.
#[test]
fn a_first_gate_in_a_worktree_names_what_differs_from_another_one() {
    let project = Project::new();
    let places = tempfile::tempdir().unwrap();
    let places = fastgate_base::path::canonical(places.path()).unwrap();
    let [one, two, tools] = ["one", "two", "tools"].map(|name| places.join(name));
    project.worktree(&one);
    project.worktree(&two);
    std::fs::create_dir(&tools).unwrap();
    std::fs::write(tools.join("note"), "").unwrap();
    let host = std::env::var_os("PATH").unwrap();
    let names = format!(
        "the environment variable PATH; in PATH added `{}`). ",
        tools.display()
    );
    let longer = std::env::split_paths(&host).chain([tools]);
    let longer = std::env::join_paths(longer).unwrap();
    let ran = |place: &Path, search: &OsStr, args: &[&str]| {
        let mut command = project.sample.kept_command();
        command.current_dir(place).env("PATH", search).args(args);
        stdout(&command.output().unwrap())
    };
    let alone = "there is no matching verified pass (no earlier run of it is recorded in this \
                 checkout";
    let text = ran(&one, &host, &["gate", "--all"]);
    let line = format!("  py.typecheck, ts.typecheck ran: {alone}). ");
    assert!(text.contains(&line), "{text}");
    let text = ran(&two, &longer, &["gate", "--all"]);
    let differs = format!(
        "{alone}, and the last run in `{}` differs in ",
        one.display()
    );
    assert!(text.contains(&format!("ran: {differs}")), "{text}");
    for unit in ALL {
        let text = ran(&two, &longer, &["why", &check_of(unit)]);
        assert!(text.contains(&format!("cache: {differs}")), "{text}");
        assert!(text.contains(&names), "{text}");
    }
}
