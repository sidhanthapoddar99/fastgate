//! A file the compiler read counts for the target that compiled it, wherever the boundaries put it.

use super::super::whole::Project;
use super::{changed, kinds, planned, selects};
use crate::common::{commit, document, git};
use serde_json::Value;
use std::fs;

/// The lane compiles in a doc its boundary leaves out, a file no boundary holds and a file of a
/// boundary it does not use.
const COMPILED: [&str; 3] = ["src/guide.md", "loose/data.txt", "away/data.txt"];

const CONFIG: &str = "[boundary.lane]\npaths = ['Cargo.toml', 'Cargo.lock', 'src/**']\n\
     [boundary.away]\npaths = ['away/**']\n\
     [target.t]\nboundary = 'lane'\nrunner = 'rust'\nlib = true\nbudget = '60s'\n\
     [target.other]\nboundary = 'away'\nrunner = 'command'\ncommand = ['true']\n";

fn lane() -> Project {
    let project = Project::rust(CONFIG);
    let reads = ["guide.md", "../loose/data.txt", "../away/data.txt"];
    let reads = reads.map(|path| format!("assert!(!include_str!(\"{path}\").is_empty());\n"));
    let source = format!(
        "#[test]\nfn counted() {{\n    use std::io::Write;\n    let log = \
         std::fs::OpenOptions::new().create(true).append(true).open(\"GIT/ran\");\n    \
         log.unwrap().write_all(b\"run\\n\").unwrap();\n{}}}\n",
        reads.concat()
    );
    project.write("src/lib.rs", &source);
    for path in COMPILED.iter().chain(&["src/unread.md"]) {
        project.write(path, "one\n");
    }
    commit(
        project.root(),
        "a crate that compiles in files its boundary leaves out",
    );
    project
}

/// The diagnostics of `report` that say a build read a file its target's boundary leaves out.
fn said(report: &Value) -> Vec<String> {
    let all = report["diagnostics"].as_array().into_iter().flatten();
    let ours = all.filter(|item| item["code"] == "FG2063");
    ours.map(|item| item.to_string()).collect()
}

#[test]
fn an_edit_to_a_compiled_in_file_selects_the_target_that_compiled_it() {
    let project = lane();
    let first = project.fresh_once("the first run");
    let warned = said(&first).concat();
    for path in COMPILED {
        assert!(warned.contains(path), "{path}: {first}");
    }
    for path in COMPILED {
        selects(&project, |p| p.write(path, "two\n"), &["compiled-in"]);
        project.write(path, "one\n");
    }
    selects(&project, |p| p.write("src/unread.md", "two\n"), &[]);
}

#[test]
fn a_new_worktree_knows_what_the_target_compiled_and_check_names_it() {
    let project = lane();
    project.fresh_once("the first run");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("tree");
    let path = tree.to_str().expect("a UTF-8 path");
    git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    fs::write(tree.join("src/guide.md"), "two\n").expect("written");
    let ask = |args: &[&str]| {
        let mut command = project.sample.kept_command();
        document(
            &command
                .current_dir(&tree)
                .args(args)
                .output()
                .expect("the binary runs"),
        )
        .0
    };
    let plan = ask(&["plan", "--json", "--changed", "HEAD"]);
    assert_eq!(kinds(&plan), ["compiled-in"], "{plan}");
    let check = said(&ask(&["check", "--json"])).concat();
    for path in COMPILED {
        assert!(check.contains(path), "{path}: {check}");
    }
}

/// `reads` closes the gap for a machine with no list, so nothing is left to say.
#[test]
fn a_declared_compiled_in_file_is_neither_listed_nor_named() {
    let project = lane();
    let reads = format!("lib = true\nreads = {COMPILED:?}\n");
    project.configure(&CONFIG.replace("lib = true\n", &reads));
    let first = project.fresh_once("the first run");
    assert!(said(&first).is_empty(), "{first}");
    selects(&project, |p| p.write("src/guide.md", "two\n"), &["reads"]);
}

/// Cargo watches every file of a package whose build script names none. That is no sign that the
/// build read them, so an edit to its docs starts no tests.
#[test]
fn a_file_cargo_watches_only_by_default_selects_nothing() {
    let project = lane();
    project.configure(&CONFIG.replace("'src/**'", "'src/**', 'build.rs'"));
    project.write("build.rs", "fn main() {}\n");
    commit(project.root(), "a build script that names no file");
    project.fresh_once("the first run");
    project.write("src/unread.md", "two\n");
    let (plan, _) = planned(&project);
    assert!(kinds(&plan).is_empty(), "{plan}");
    project.write("src/unread.md", "one\n");
    project.write("src/guide.md", "two\n");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 0, "{report}");
}
