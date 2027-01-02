//! Which files a change makes a lint check.

use super::fixture;
use crate::common::{code, git};
use std::fs;

#[test]
fn a_changed_tool_config_reaches_the_entire_unit() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/ruff.toml"), "# changed\n").unwrap();
    let (doc, output) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&output), 1, "{doc}");
    assert_eq!(doc["targets"][0]["checked"], 2, "{doc}");
    assert_eq!(
        doc["targets"][0]["findings"][0]["file"], "app/b.py",
        "{doc}"
    );
}

#[test]
fn unowned_paths_neither_select_nor_widen_a_lint_unit() {
    let sample = fixture();
    let root = sample.dir.path();
    let package = root.join("package");
    fs::create_dir(&package).unwrap();
    for name in ["app", ".fastgate"] {
        fs::rename(root.join(name), package.join(name)).unwrap();
    }
    let outside = root.join("shared.txt");
    let inside = package.join("README.md");
    for file in [&outside, &inside] {
        fs::write(file, "before\n").unwrap();
    }
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "lint a package inside a repository"],
    );
    for (file, args, source) in [
        (
            outside,
            &["run", "python.lint", "--delta", "HEAD", "--json"][..],
            "original\n",
        ),
        (
            inside,
            &["run", "--only", "lint", "--delta", "HEAD", "--json"][..],
            "changed\n",
        ),
    ] {
        fs::write(&file, "changed\n").unwrap();
        fs::write(package.join("app/a.py"), source).unwrap();
        let output = sample.run_in(&package, args, &[]);
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(code(&output), 0, "{file:?}: {doc}");
        if source == "original\n" {
            assert_eq!(doc["verdict"]["state"], "no_work", "{doc}");
        } else {
            assert_eq!(doc["targets"][0]["checked"], 1, "{doc}");
        }
        fs::write(file, "before\n").unwrap();
    }
}

#[test]
fn an_ignored_tracked_symlink_change_checks_a_unit_in_full() {
    use std::os::unix::fs::symlink;

    let sample = fixture();
    let root = sample.dir.path();
    sample.write(".fastignore", "/pivot\n");
    let link = root.join("pivot");
    symlink("app/a.py", &link).unwrap();
    git(root, &["add", ".fastignore", "pivot"]);
    git(
        root,
        &["commit", "-qm", "track an otherwise ignored symlink"],
    );
    fs::remove_file(&link).unwrap();
    symlink("app/b.py", &link).unwrap();
    let (doc, output) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&output), 1, "{doc}");
    assert_eq!(doc["targets"][0]["checked"], 2, "{doc}");
    assert_eq!(
        doc["targets"][0]["findings"][0]["file"], "app/b.py",
        "{doc}"
    );
}

/// Git's diff cannot see an edit behind an assume-unchanged flag, so the changed-only check warns
/// and checks every unit in full, which finds the hidden edit.
#[test]
fn a_hidden_index_flag_checks_a_unit_in_full_and_warns() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/b.py"), "fine\n").unwrap();
    git(root, &["commit", "-qam", "only clean files"]);
    git(
        root,
        &["update-index", "--assume-unchanged", "--", "app/a.py"],
    );
    fs::write(root.join("app/a.py"), "bad\n").unwrap();
    let (doc, output) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert_eq!(code(&output), 1, "{doc}");
    assert_eq!(doc["targets"][0]["checked"], 2, "{doc}");
    assert_eq!(
        doc["targets"][0]["findings"][0]["file"], "app/a.py",
        "{doc}"
    );
    let diags = doc["diagnostics"].as_array().expect("diagnostics");
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == "FG3007" && d["severity"] == "warning"),
        "{doc}"
    );
}

/// A file of one checkout that is tracked here, so a diff shows how its rules left.
#[test]
fn clearing_or_deleting_a_local_file_checks_the_new_scope() {
    for remove in [false, true] {
        let sample = fixture();
        let root = sample.dir.path();
        let local = ".fastgate/local/boundaries/python.yaml";
        sample.write(local, "paths: ['app/a*.py']\n");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "leave one file out of the lint"]);
        let (before, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD~1"]);
        assert_eq!(code(&out), 0, "{before}");
        assert_eq!(before["targets"][0]["checked"], 1, "{before}");
        if remove {
            fs::remove_file(root.join(local)).unwrap();
        } else {
            sample.write(local, "{}\n");
        }
        let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
        assert_eq!(code(&out), 1, "remove={remove}: {doc}");
        assert_eq!(
            doc["targets"][0]["findings"][0]["file"], "app/b.py",
            "{doc}"
        );
    }
}
