//! A folder on `PATH` whose path holds a name fastgate never opens, such as the folder of an
//! agent session, and what it does to the passes.

use super::{ALL, MYPY, Project, TSC, TY};
use crate::common::{commit, write_script};
use std::path::{Path, PathBuf};

const NOT_PRIVATE: &str = "case $PATH in *cswap*) echo 'a private folder' >&2; exit 9 ;; esac";

/// The project with tools that are scripts, which `env` starts with the first `sh` on `PATH`, as an
/// installed npm program starts with `node`. Each runs `first` before it does its work.
fn project(first: &str) -> Project {
    let project = Project::new();
    let file = project.root().join("fastgate.toml");
    let config = crate::common::project_text(&file).unwrap();
    project.write("fastgate.toml", &config.replace("launcher = ['sh']\n", ""));
    for (tool, text) in [("web/tsc", TSC), ("app/mypy", MYPY), ("app/ty", TY)] {
        let text = format!("#!/usr/bin/env sh\n{first}\n{text}");
        write_script(&project.root().join(tool), &text);
    }
    commit(project.root(), "tools that start by themselves");
    project.write("web/a.ts", "export const a = 3\n");
    project.write("app/a.py", "a = 3\n");
    project.write("app/b.py", "b = 3\n");
    project
}

/// The session folder of `account` below `outside`, and a `PATH` that starts with it.
fn session(outside: &Path, account: &str) -> (PathBuf, PathBuf) {
    let private = outside.join(".cswap").join(account).join("bin");
    std::fs::create_dir_all(&private).unwrap();
    write_script(&private.join("rm"), "#!/bin/sh\nexit 1\n");
    let host = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(private.clone()).chain(std::env::split_paths(&host));
    let path = std::env::join_paths(dirs).unwrap();
    (private, path.into())
}

/// Two agents that take turns in one checkout, each with a folder of its own first on `PATH`.
#[test]
fn a_private_folder_on_the_search_path_neither_reaches_a_tool_nor_costs_a_pass() {
    let mut project = project(NOT_PRIVATE);
    let outside = tempfile::tempdir().unwrap();
    project.env = vec![("PATH", session(outside.path(), "one").1)];
    for unit in ALL {
        project.settled(unit, "the folder holds another program");
    }
    project.env = vec![("PATH", session(outside.path(), "two").1)];
    for unit in ALL {
        project.reused(unit, "another session's folder");
    }
}

/// Another copy of the program lies further on, and quietly starting that one would check with a
/// program the person's shell does not start.
#[test]
fn a_program_that_only_a_private_folder_puts_first_stops_the_unit_and_says_so() {
    let mut project = project(NOT_PRIVATE);
    let outside = tempfile::tempdir().unwrap();
    let (private, path) = session(outside.path(), "one");
    write_script(&private.join("sh"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    project.env = vec![("PATH", path)];
    for unit in ALL {
        let (doc, exit) = project.check(unit);
        assert_eq!(exit, 3, "{doc:#}");
        let said = doc.to_string();
        assert!(said.contains("holds `sh`"), "{doc:#}");
        assert!(said.contains(&private.display().to_string()), "{doc:#}");
    }
}

/// The first call of each tool makes a folder that `PATH` names. The pass is kept under a `PATH`
/// without it, so no later call of the tool may see it either.
#[test]
fn a_folder_that_appears_during_the_check_does_not_reach_the_tool() {
    let outside = tempfile::tempdir().unwrap();
    let late = outside.path().join("late");
    let mut project = project(&format!(
        "case $PATH in *{late}*) echo 'the late folder' >&2; exit 9 ;; esac\nmkdir -p {late}",
        late = late.display()
    ));
    let host = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(late.clone()).chain(std::env::split_paths(&host));
    project.env = vec![("PATH", std::env::join_paths(dirs).unwrap().into())];
    for unit in ALL {
        let _ = std::fs::remove_dir(&late);
        let (doc, exit) = project.check(unit);
        assert_eq!(exit, 0, "{unit}: {doc:#}");
        assert!(late.is_dir(), "{unit} made the folder");
    }
}
