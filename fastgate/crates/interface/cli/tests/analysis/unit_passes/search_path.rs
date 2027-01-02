//! A folder on `PATH` whose path holds a name fastgate never opens, such as the folder of an
//! agent session, and what it does to the passes.

use super::{MYPY, Project, TSC, TY, check_of, languages};
use crate::common::{commit, git, write_script};
use std::path::{Path, PathBuf};

/// Variables that each command of a project gets.
type Env = Vec<(&'static str, PathBuf)>;

const NOT_PRIVATE: &str = "case $PATH in *cswap*) echo 'a private folder' >&2; exit 9 ;; esac";

/// The two projects with tools that are scripts, which `env` starts with the first `sh` on `PATH`, as
/// an installed npm program starts with `node`. Each runs `first` before it does its work.
fn projects(first: &str) -> [Project; 2] {
    let scripts = [("web/tsc", TSC), ("app/mypy", MYPY), ("app/ty", TY)].map(|(tool, text)| {
        let text = format!("#!/usr/bin/env sh\n{first}\n{text}");
        (tool, text)
    });
    both(|project| {
        started_by(project, |tool| format!("./{tool}"));
        for (tool, text) in &scripts {
            write_script(&project.root().join(tool), text);
        }
        commit(project.root(), "tools that start by themselves");
        project.write("web/a.ts", "export const a = 3\n");
        project.write("app/a.py", "a = 3\n");
        project.write("app/b.py", "b = 3\n");
    })
}

/// The project of mypy and the one of ty, after `edit`.
fn both(edit: impl Fn(&Project)) -> [Project; 2] {
    let projects = [Project::new(), Project::with_ty()];
    projects.iter().for_each(edit);
    projects
}

/// The tool that checks the project's Python.
fn python_tool(project: &Project) -> &'static str {
    if project.python == "ty" { "ty" } else { "mypy" }
}

/// Starts each tool of the project by the words that `run` gives for it.
fn started_by(project: &Project, run: impl Fn(&str) -> String) {
    for (name, text) in languages(python_tool(project), run) {
        project.write(&format!(".fastgate/{name}"), &text);
    }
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
    let outside = tempfile::tempdir().unwrap();
    for mut project in projects(NOT_PRIVATE) {
        project.env = vec![("PATH", session(outside.path(), "one").1)];
        project.all(&project.units(), "the folder holds another program");
        project.all(&[], "nothing changed");
        project.env = vec![("PATH", session(outside.path(), "two").1)];
        project.all(&[], "another session's folder");
    }
}

/// A tool's check counts the folders of the search path as a test does.
#[test]
fn an_empty_folder_costs_no_pass_until_it_holds_a_program() {
    let outside = tempfile::tempdir().unwrap();
    let empty = outside.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let host = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(empty.clone()).chain(std::env::split_paths(&host));
    let path = PathBuf::from(std::env::join_paths(dirs).unwrap());
    for mut project in projects("") {
        project.all(&project.units(), "nothing is stored yet");
        project.env = vec![("PATH", path.clone())];
        project.all(&[], "the added folder is empty");
        write_script(&empty.join("sh"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
        project.all(&project.units(), "the folder holds another `sh`");
        std::fs::remove_file(empty.join("sh")).unwrap();
    }
}

/// The one warning about `program`, which names all its `units` and `folder`.
#[track_caller]
fn warned(doc: &serde_json::Value, units: &[&str], program: &str, folder: &Path) {
    let said = doc["diagnostics"].as_array().unwrap();
    let own = |one: &&serde_json::Value| {
        let cause = one["cause"].as_str().unwrap_or_default();
        one["code"] == "FG9002" && cause.contains(&format!("`{program}`"))
    };
    let said: Vec<_> = said.iter().filter(own).collect();
    assert_eq!(said.len(), 1, "{program}: {doc:#}");
    assert_eq!(said[0]["severity"], "warning", "{doc:#}");
    let cause = said[0]["cause"].as_str().unwrap();
    let checks = units.iter().map(|unit| check_of(unit));
    for word in checks.chain([folder.display().to_string()]) {
        assert!(cause.contains(&format!("`{word}`")), "{word}: {cause}");
    }
}

/// Another copy of the program lies further on, and quietly starting that one would check with a
/// program the person's shell does not start. No key can hold the first one, so no pass stands.
#[test]
fn a_program_that_a_private_folder_puts_first_runs_and_leaves_no_pass() {
    let outside = tempfile::tempdir().unwrap();
    let (private, path) = session(outside.path(), "one");
    write_script(
        &private.join("sh"),
        "#!/bin/sh\nCOPY=private exec /bin/sh \"$@\"\n",
    );
    for mut project in projects("[ \"$COPY\" = private ] || { echo 'another sh' >&2; exit 9; }") {
        project.env = vec![("PATH", path.clone())];
        let units = project.units();
        for _ in 0..2 {
            let doc = project.all(&units, "nothing can key its interpreter");
            warned(&doc, &units, "sh", &private);
        }
    }
}

/// A virtual environment at `.env` that the shell has activated, with the tools in it.
#[test]
fn a_tool_in_a_private_folder_runs_beside_the_passes_of_another_copy() {
    let copies = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let environment = outside.path().join(".env");
    let private = environment.join("bin");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(environment.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
    for (tool, text) in [("tsc", TSC), ("mypy", MYPY), ("ty", TY)] {
        write_script(&copies.path().join(tool), &format!("#!/bin/sh\n{text}"));
        let text = format!("#!/bin/sh\necho {tool} >> ../.git/private\n{text}");
        write_script(&private.join(tool), &text);
    }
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
    let projects = both(|project| {
        started_by(project, str::to_owned);
        commit(project.root(), "tools by their bare names");
        project.write("web/a.ts", "export const a = 3\n");
        project.write("app/a.py", "a = 3\n");
        project.write("app/b.py", "b = 3\n");
    });
    for project in projects {
        beside_the_passes(project, (&plain, &active), &private);
    }
}

/// The passes with the variables `plain` stand while a check with `active` starts the tools of the
/// folder `private`.
fn beside_the_passes(mut project: Project, (plain, active): (&Env, &Env), private: &Path) {
    let calls = project.root().join(".git/private");
    let started = || std::fs::read_to_string(&calls).unwrap_or_default();
    let units = project.units();
    let tools = ["tsc", python_tool(&project)];
    project.env.clone_from(plain);
    project.all(&units, "another copy");
    assert_eq!(started(), "", "no private copy started");
    project.env.clone_from(active);
    for _ in 0..2 {
        let doc = project.all(&units, "nothing can key the private copy");
        for (unit, tool) in units.into_iter().zip(tools) {
            warned(&doc, &[unit], tool, private);
        }
    }
    for tool in tools {
        assert!(started().contains(tool), "the private {tool} ran");
    }
    project.env.clone_from(plain);
    project.all(&[], "the passes of the other copy stand");
}

/// The first call of each tool makes a folder that `PATH` names. The pass is kept under a `PATH`
/// without it, so no later call of the tool may see it either.
#[test]
fn a_folder_that_appears_during_the_check_does_not_reach_the_tool() {
    let outside = tempfile::tempdir().unwrap();
    let late = outside.path().join("late");
    let first = format!(
        "case $PATH in *{late}*) echo 'the late folder' >&2; exit 9 ;; esac\nmkdir -p {late}",
        late = late.display()
    );
    let host = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(late.clone()).chain(std::env::split_paths(&host));
    let path = PathBuf::from(std::env::join_paths(dirs).unwrap());
    for mut project in projects(&first) {
        project.env = vec![("PATH", path.clone())];
        for unit in project.units() {
            let _ = std::fs::remove_dir(&late);
            let (doc, exit) = project.check(unit);
            assert_eq!(exit, 0, "{unit}: {doc:#}");
            assert!(late.is_dir(), "{unit} made the folder");
        }
    }
}

/// `.env` is a common name for a Python environment, and in a worktree often a link to the file of
/// the main checkout. Neither stops a check, and nothing in them is read.
#[test]
fn a_private_folder_or_link_in_the_checkout_neither_stops_a_check_nor_costs_its_pass() {
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join(".env");
    std::fs::write(&file, "A=1\n").unwrap();
    for project in projects("") {
        project.write(".git/info/exclude", ".env\n");
        project.write(".env/lib/a.py", "a = 1\n");
        let link = project.root().join("web/.env");
        fastgate_base::fs::link::symlink(&file, &link).unwrap();
        project.all(&project.units(), "an environment and a link");
        project.all(&[], "nothing changed");
    }
}

#[test]
fn agents_share_passes_only_for_variables_the_tool_receives() {
    let probe = r#"test -z "$CODEX_HOME$GIT_PAGER$CODEX_TOOL_CALL_ID" && test -n "$SETTING" || exit 8
printf '%s\n' "$PATH" > ../.git/tool-path"#;
    let [mut project, _] = projects(probe);
    project.write(
        ".fastgate/fastgate.yaml",
        "checks: { variables: { mode: strict, keep: [SETTING] } }\n",
    );
    git(project.root(), &["add", ".fastgate/fastgate.yaml"]);
    git(project.root(), &["commit", "-qm", "strict checks"]);
    let guard = project.sample.home.path().join(".claude/guard");
    std::fs::create_dir_all(&guard).unwrap();
    write_script(&guard.join("rm"), "#!/bin/sh\nexit 1\n");
    let host = std::env::var_os("PATH").unwrap();
    let path = std::iter::once(guard.clone()).chain(std::env::split_paths(&host));
    project.env = vec![
        ("PATH", std::env::join_paths(path).unwrap().into()),
        ("CLAUDE_CONFIG_DIR", guard.parent().unwrap().to_owned()),
        ("CODEX_HOME", "/unused".into()),
        ("GIT_PAGER", "cat".into()),
        ("CODEX_TOOL_CALL_ID", "session".into()),
        ("SETTING", "first".into()),
    ];
    project.green("ts", true, "the tool gets only the setting");
    let seen = std::fs::read_to_string(project.root().join(".git/tool-path")).unwrap();
    assert_eq!(std::env::split_paths(&seen).next(), Some(guard));
    project.env = vec![("SETTING", "first".into())];
    project.green("ts", false, "same setting");
    project.env = vec![("SETTING", "second".into())];
    project.green("ts", true, "different setting");
}

#[test]
fn native_tools_and_their_passes_share_the_shortened_shell_path() {
    let [mut project, _] = projects("case $PATH in *unused-tools*) exit 9 ;; esac");
    let bin = project.sample.home.path().join("unused-tools");
    std::fs::create_dir_all(&bin).unwrap();
    write_script(&bin.join("helper"), "#!/bin/sh\nexit 1\n");
    project.write(
        ".fastgate/fastgate.yaml",
        &format!("checks: {{ path: {{ remove: ['{}'] }} }}\n", bin.display()),
    );
    let host = std::env::var_os("PATH").unwrap();
    let search = std::iter::once(bin).chain(std::env::split_paths(&host));
    project.env = vec![("PATH", std::env::join_paths(search).unwrap().into())];
    project.fresh("ts", "the native tool never sees the removed folder");
    project.env.clear();
    project.reused("ts", "the same search path");
}
