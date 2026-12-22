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

/// The tool's one warning, which names the units, `program` and `folder`.
#[track_caller]
fn warned(doc: &serde_json::Value, unit: &str, program: &str, folder: &Path) {
    let said = doc["diagnostics"].as_array().unwrap();
    let said: Vec<_> = said.iter().filter(|one| one["code"] == "FG9002").collect();
    assert_eq!(said.len(), 1, "{doc:#}");
    assert_eq!(said[0]["severity"], "warning", "{doc:#}");
    let cause = said[0]["cause"].as_str().unwrap();
    for word in [unit, program, &folder.display().to_string()] {
        assert!(cause.contains(&format!("`{word}`")), "{word}: {cause}");
    }
}

/// Another copy of the program lies further on, and quietly starting that one would check with a
/// program the person's shell does not start. No key can hold the first one, so no pass stands.
#[test]
fn a_program_that_a_private_folder_puts_first_runs_and_leaves_no_pass() {
    let mut project = project("[ \"$COPY\" = private ] || { echo 'another sh' >&2; exit 9; }");
    let outside = tempfile::tempdir().unwrap();
    let (private, path) = session(outside.path(), "one");
    write_script(
        &private.join("sh"),
        "#!/bin/sh\nCOPY=private exec /bin/sh \"$@\"\n",
    );
    project.env = vec![("PATH", path)];
    for unit in ALL {
        for _ in 0..2 {
            let doc = project.fresh(unit, "nothing can key its interpreter");
            warned(&doc, unit, "sh", &private);
        }
    }
}

/// A virtual environment at `.env` that the shell has activated, with the tools in it.
#[test]
fn a_tool_in_a_private_folder_runs_beside_the_passes_of_another_copy() {
    let mut project = Project::new();
    let file = project.root().join("fastgate.toml");
    let mut config = crate::common::project_text(&file).unwrap();
    let copies = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let environment = outside.path().join(".env");
    let private = environment.join("bin");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(environment.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
    config = config.replace("launcher = ['sh']\n", "");
    for (tool, text) in [("tsc", TSC), ("mypy", MYPY), ("ty", TY)] {
        config = config.replace(&format!("'./{tool}'"), &format!("'{tool}'"));
        write_script(&copies.path().join(tool), &format!("#!/bin/sh\n{text}"));
        let text = format!("#!/bin/sh\necho private >> ../.git/private\n{text}");
        write_script(&private.join(tool), &text);
    }
    project.write("fastgate.toml", &config);
    commit(project.root(), "tools by their bare names");
    project.write("web/a.ts", "export const a = 3\n");
    project.write("app/a.py", "a = 3\n");
    project.write("app/b.py", "b = 3\n");
    let host = std::env::var_os("PATH").unwrap();
    let host = || std::env::split_paths(&host);
    let path = |first: &[&Path]| {
        let first = first.iter().map(|folder| folder.to_path_buf());
        PathBuf::from(std::env::join_paths(first.chain(host())).unwrap())
    };
    let plain = vec![("PATH", path(&[copies.path()]))];
    let active = vec![
        ("PATH", path(&[&private, copies.path()])),
        ("VIRTUAL_ENV", environment.clone()),
    ];
    for (unit, tool) in ALL.into_iter().zip(["tsc", "mypy", "ty"]) {
        project.env.clone_from(&plain);
        project.settled(unit, "another copy");
        assert!(!project.root().join(".git/private").exists(), "{unit}");
        project.env.clone_from(&active);
        for _ in 0..2 {
            let doc = project.fresh(unit, "nothing can key the private copy");
            warned(&doc, unit, tool, &private);
        }
        std::fs::remove_file(project.root().join(".git/private")).expect("the private copy ran");
        project.env.clone_from(&plain);
        project.reused(unit, "the pass of the other copy stands");
    }
}

/// One command names all its units in one warning.
#[test]
fn units_of_one_private_folder_share_one_warning() {
    let mut project = project("");
    let outside = tempfile::tempdir().unwrap();
    let (private, path) = session(outside.path(), "one");
    write_script(&private.join("sh"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    project.env = vec![("PATH", path)];
    let (doc, exit) = crate::common::document(&project.run(&["typecheck", "--json"]));
    assert_eq!(exit, 0, "{doc:#}");
    for unit in ALL {
        warned(&doc, unit, "sh", &private);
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

/// `.env` is a common name for a Python environment, and in a worktree often a link to the file of
/// the main checkout. Neither stops a check, and nothing in them is read.
#[test]
fn a_private_folder_or_link_in_the_checkout_neither_stops_a_check_nor_costs_its_pass() {
    let project = project("");
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join(".env"), "A=1\n").unwrap();
    project.write(".git/info/exclude", ".env\n");
    project.write(".env/lib/a.py", "a = 1\n");
    fastgate_base::fs::link::symlink(
        &outside.path().join(".env"),
        &project.root().join("web/.env"),
    )
    .unwrap();
    for unit in ALL {
        project.settled(unit, "an environment and a link");
    }
}
