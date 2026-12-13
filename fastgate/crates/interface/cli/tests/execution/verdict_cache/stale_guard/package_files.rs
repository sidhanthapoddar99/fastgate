//! Permanent proofs for the files of a package itself: the ones Cargo watches for a build script
//! that names none, and the ones the compiler names through `..` or by an odd name.

use super::*;
use std::os::unix::fs::symlink;

const READS_DATA: &str = "fn main() {\n    \
     println!(\"cargo::rustc-env=VALUE={}\", std::fs::read_to_string(\"data/v\").unwrap().trim());\n}\n";
const VALUE_FROM_SCRIPT: &str = "pub fn value() -> i32 { env!(\"VALUE\").parse().unwrap_or(0) }\n";

/// A workspace whose `mathlib` takes its value from `data/v`, which its build script reads and does
/// not name.
fn unnamed_data(ignored: &str, data: &str) -> Project {
    let project = build_script_workspace(READS_DATA, &[(data, "3\n")]);
    let root = project.sample.dir.path();
    fs::write(root.join(".gitignore"), format!("/target\n{ignored}\n")).unwrap();
    fs::write(root.join("mathlib/src/lib.rs"), VALUE_FROM_SCRIPT).unwrap();
    project
}

fn assert_fails_twice(project: &Project, what: &str) {
    for attempt in ["first", "second"] {
        let (code, report) = run_leaf(project);
        assert_eq!(code, 1, "{what}, {attempt} run: {report:#}");
        assert!(!matched_pass(&report), "{what}, {attempt} run: {report:#}");
    }
}

/// A watched folder holds only the files really below it, however the compiler spells a path.
#[test]
fn file_named_through_a_watched_folder_keeps_the_pass_until_it_changes() {
    if common::guard_off() {
        return;
    }
    for watched in ["src", "."] {
        let script = format!("fn main() {{ println!(\"cargo::rerun-if-changed={watched}\"); }}\n");
        let project = build_script_workspace(&script, &[("mathlib/v.in", "3")]);
        let root = project.sample.dir.path();
        fs::write(
            root.join("mathlib/src/lib.rs"),
            "pub fn value() -> i32 { include!(\"../v.in\") }\n",
        )
        .unwrap();
        commit_workspace(root);
        settle_pass(&project);
        write_with_restored_mtime(&root.join("mathlib/v.in"), "4");
        assert_fails_twice(&project, watched);
    }
}

/// Cargo follows a tracked link to a folder and takes every file behind it, ignored ones too.
#[test]
fn files_behind_a_linked_folder_are_watched_by_default() {
    if common::guard_off() {
        return;
    }
    for ignored in ["", "/data/v"] {
        let project = unnamed_data(ignored, "data/v");
        let root = project.sample.dir.path();
        symlink("../data", root.join("mathlib/data")).unwrap();
        commit_workspace(root);
        settle_pass(&project);
        write_with_restored_mtime(&root.join("data/v"), "4\n");
        assert_fails_twice(&project, ignored);
    }
}

/// Cargo asks Git for a package's files only when the package's manifest is in the index.
#[test]
fn package_outside_the_index_is_watched_from_the_disk() {
    if common::guard_off() {
        return;
    }
    let project = unnamed_data("/mathlib/data", "mathlib/data/v");
    let root = project.sample.dir.path();
    commit_workspace(root);
    common::git(root, &["rm", "-rq", "--cached", "mathlib"]);
    common::git(root, &["commit", "-qm", "mathlib is not added yet"]);
    settle_pass(&project);
    fs::write(root.join("mathlib/data/v"), "4\n").unwrap();
    assert_fails_twice(&project, "an ignored file of a new package");
}

/// The compiler escapes only spaces. It writes a name that ends with a backslash as if the next one
/// belonged to it, so that file cannot be told, and no pass may rest on it.
#[test]
fn odd_file_names_are_read_as_the_compiler_wrote_them() {
    if common::guard_off() {
        return;
    }
    for (name, readable) in [("$id a$$b\\ c.in", true), ("a\\", false)] {
        let project = workspace();
        let root = project.sample.dir.path();
        fs::create_dir(root.join("shared")).unwrap();
        fs::write(root.join("shared").join(name), "3").unwrap();
        let literal = name.replace('\\', "\\\\");
        fs::write(
            root.join("mathlib/src/lib.rs"),
            format!(
                "pub fn value() -> i32 {{ include!(\"../../shared/{literal}\") }}\n\
                 pub const OTHER: &str = include_str!(\"../Cargo.toml\");\n"
            ),
        )
        .unwrap();
        commit_workspace(root);
        if readable {
            settle_pass(&project);
        } else {
            assert_eq!(run_leaf(&project).0, 0);
        }
        fs::write(root.join("shared").join(name), "4").unwrap();
        assert_fails_twice(&project, name);
    }
}
