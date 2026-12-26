//! A file the compiler read counts for the target that compiled it, wherever the boundaries put it.

use super::super::whole::{CHECK, Project};
use super::{changed, kinds, library_of, planned, selects};
use crate::common::{commit, document, fixture, git};
use serde_json::Value;
use std::fs;

/// The lane compiles in a doc its boundary leaves out, a file no boundary holds and a file of a
/// boundary it does not use.
const COMPILED: [&str; 3] = ["src/guide.md", "loose/data.txt", "away/data.txt"];

/// The files of the crate.
const OWN: &str = "Cargo.toml, Cargo.lock, src/**";
const AWAY: (&str, &str) = (
    "boundaries/away.yaml",
    "paths: [away/**]\ncustom: { unit: { type: test, run: ['true'], reads: [] } }\n",
);

/// The boundary `app` of the crate, whose files are `paths`. `more` is a line for its check.
fn app(paths: &str, more: &str) -> String {
    library_of(paths) + "    case-limit: 60s\n" + more
}

/// The line that names each compiled-in file as a read.
fn declared() -> String {
    format!("    reads: {COMPILED:?}\n")
}

fn lane() -> Project {
    let project = Project::cargo_with(&[("boundaries/app.yaml", &app(OWN, "")), AWAY]);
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

#[test]
fn check_warns_only_for_builds_with_the_current_settings() {
    let project = lane();
    let check = || {
        let mut command = project.sample.kept_command();
        let (doc, exit) = document(&command.args(["check", "--json"]).output().unwrap());
        assert_eq!(exit, 0, "{doc}");
        said(&doc)
    };
    project.fresh_once("the first build");
    assert!(check().concat().contains("loose/data.txt"));
    let changed = app(OWN, "    env: { MODE: other }\n");
    project.config(&[("boundaries/app.yaml", &changed), AWAY]);
    assert!(
        check().is_empty(),
        "only the previous build read those files"
    );
    let next = project.fresh_once("the new build");
    assert!(said(&next).concat().contains("loose/data.txt"), "{next}");
    assert!(check().concat().contains("loose/data.txt"));
}

/// `reads` closes the gap for a machine with no list, so nothing is left to say.
#[test]
fn a_declared_compiled_in_file_is_neither_listed_nor_named() {
    let project = lane();
    project.config(&[("boundaries/app.yaml", &app(OWN, &declared())), AWAY]);
    let first = project.fresh_once("the first run");
    assert!(said(&first).is_empty(), "{first}");
    selects(&project, |p| p.write("src/guide.md", "two\n"), &["reads"]);
}

/// Cargo watches every file of a package whose build script names none. That is no sign that the
/// build read them, so an edit to its docs starts no tests.
#[test]
fn a_file_cargo_watches_only_by_default_selects_nothing() {
    let project = lane();
    let scripted = app(&format!("{OWN}, build.rs"), "");
    project.config(&[("boundaries/app.yaml", &scripted), AWAY]);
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

/// Git may name a checkout by a link on the way to it, while the build names the real folder.
#[test]
fn a_checkout_opened_through_a_link_lists_the_same_files() {
    let project = lane();
    let beside = tempfile::tempdir().expect("a folder");
    let link = beside.path().join("link");
    std::os::unix::fs::symlink(project.root(), &link).expect("a link");
    let first = project.run_in(&link);
    assert!(said(&first).concat().contains("src/guide.md"), "{first}");
    selects(
        &project,
        |p| p.write("src/guide.md", "two\n"),
        &["compiled-in"],
    );
}

/// A part that runs by name alone is run by the group it is a part of, so an edit selects that one,
/// and a declared file leaves nothing to say.
#[test]
fn a_file_an_opt_in_part_compiled_selects_the_whole() {
    let project = lane();
    let beside = "[package]\nname = 'beside'\nversion = '0.1.0'\nedition = '2024'\n";
    project.write("beside/Cargo.toml", beside);
    project.write("beside/src/lib.rs", "#[test]\nfn runs() {}\n");
    fixture::lock(&project.root().join("beside"), "beside");
    let both = format!("{OWN}, beside/**");
    project.config(&[("boundaries/app.yaml", &app(&both, "")), AWAY]);
    commit(project.root(), "a second crate for the same group");
    let ask = |args: &[&str]| {
        let mut command = project.sample.kept_command();
        document(&command.args(args).output().expect("the binary runs")).0
    };
    let first = ask(&["run", "--json", CHECK]);
    assert_eq!(first["exit_code"], 0, "{first}");
    assert!(!said(&ask(&["check", "--json"])).is_empty(), "{first}");
    project.write("src/guide.md", "two\n");
    let plan = ask(&["plan", "--json", "--changed", "HEAD"]);
    let targets = plan["targets"].as_array().expect("targets");
    let names: Vec<_> = targets.iter().map(|target| &target["name"]).collect();
    assert_eq!(names, [CHECK], "{plan}");
    project.write("src/guide.md", "one\n");
    project.config(&[("boundaries/app.yaml", &app(&both, &declared())), AWAY]);
    let check = ask(&["check", "--json"]);
    assert!(said(&check).is_empty(), "{check}");
}
