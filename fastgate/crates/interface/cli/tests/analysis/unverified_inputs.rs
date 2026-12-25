//! Inputs without a Git comparison still reach their consumers in changed plans and runs.

use crate::common::{Sample, code, git, write};

fn names(doc: &serde_json::Value) -> Vec<&str> {
    doc["targets"]
        .as_array()
        .expect("run plan")
        .iter()
        .map(|target| target["name"].as_str().expect("target name"))
        .collect()
}

#[test]
fn a_clean_git_change_plan_still_selects_external_consumers() {
    let s = Sample::new();
    let outside = tempfile::tempdir().expect("external tree");
    let config = format!(
        "[target.normal]\nrunner = \"command\"\ncommand = [\"true\"]\n\
         [target.external]\nrunner = \"command\"\ncommand = [\"touch\", \"proof\"]\nselection = \"affected\"\n\
         [target.native]\nrunner = \"command\"\ncommand = [\"true\"]\nrung = \"lint\"\nreads = [\"src/**\"]\n\
         [external.tree]\nroot = {:?}\ntargets = [\"external\", \"native\"]\n",
        outside.path().to_str().unwrap()
    );
    let root = s.dir.path();
    crate::common::write_project(root.join("fastgate.toml"), config).expect("config");
    git(root, &["commit", "-qam", "external dependencies"]);
    for text in ["first", "a later edit outside the checkout"] {
        std::fs::write(outside.path().join("file"), text).expect("external input");
        let (plan, out) = s.json(&["plan", "--changed", "HEAD"]);
        assert_eq!(code(&out), 0, "{plan}");
        assert_eq!(names(&plan), ["external"]);
        assert_eq!(plan["targets"][0]["reasons"][0]["kind"], "unverified-input");
        let (lint, out) = s.json(&["plan", "--changed", "HEAD", "--rung", "lint"]);
        assert_eq!(code(&out), 0, "{lint}");
        assert_eq!(names(&lint), ["native"]);
    }
    let (run, out) = s.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{run}");
    assert!(root.join("proof").is_file());
}

#[test]
fn unverified_include_membership_and_local_config_widen_a_changed_plan() {
    let s = Sample::new();
    let root = s.dir.path();
    let target =
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\nselection = \"affected\"\n";
    let project = root.join("fastgate.toml");
    crate::common::write_project(&project, target).expect("config");
    git(root, &["commit", "-qam", "tracked configuration"]);
    let (clean, out) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{clean}");
    assert!(names(&clean).is_empty());

    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(root.join(".git/info/exclude"))
        .expect("fixture ignore file")
        .write_all(b"fastgate.local.toml\n")
        .expect("ignore local settings");
    write(root, "fastgate.local.toml", "[defaults]\nbudget = \"2s\"\n");
    let (local, out) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{local}");
    assert_eq!(names(&local), ["t"]);
    std::fs::remove_file(root.join("fastgate.local.toml")).expect("remove override fixture");
    crate::common::write_project(
        &project,
        format!("[project]\ninclude = [\"parts/*.toml\"]\n{target}"),
    )
    .expect("include glob");
    git(root, &["commit", "-qam", "glob membership"]);
    let (members, out) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{members}");
    assert_eq!(
        names(&members),
        ["t"],
        "an empty include glob still has unknown membership"
    );
}

#[test]
fn clearing_an_external_include_still_selects_its_consumers() {
    let s = Sample::new();
    let outside = tempfile::tempdir().expect("outside project");
    let include = outside.path().join("part.toml");
    std::fs::write(&include, "[defaults]\nbudget = \"2s\"\n").expect("populated include");
    let root = s.dir.path();
    let config = format!(
        "[project]\ninclude = [{:?}]\n\
         [target.consumer]\nrunner = \"command\"\ncommand = [\"touch\", \"proof\"]\nselection = \"affected\"\n\
         [[rule]]\npaths = [\"note.md\"]\nignore = true\n",
        include.to_str().unwrap()
    );
    crate::common::write_project(root.join("fastgate.toml"), config).expect("project");
    std::fs::write(root.join("note.md"), "before").expect("tracked note");
    git(root, &["add", "fastgate.toml", ".fastgate", "note.md"]);
    git(root, &["commit", "-qm", "fixed external include"]);
    std::fs::write(include, "").expect("empty include");
    std::fs::write(root.join("note.md"), "after").expect("ignored change");
    let (plan, output) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{plan}");
    assert_eq!(names(&plan), ["consumer"]);
    let (run, output) = s.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{run}");
    assert!(root.join("proof").is_file());
}

#[test]
fn an_external_input_of_a_part_selects_the_target_that_runs_it() {
    let s = Sample::new();
    let outside = tempfile::tempdir().expect("external tree");
    let root = s.dir.path();
    let config = format!(
        "[target.joined]\nrunner = \"parts\"\nparts = [\"part\"]\n\
         [target.part]\nrunner = \"command\"\nselection = \"opt-in\"\ncommand = [\"true\"]\n\
         [external.tree]\nroot = {:?}\ntargets = [\"part\"]\n",
        outside.path().to_str().unwrap()
    );
    crate::common::write_project(root.join("fastgate.toml"), config).expect("project");
    git(root, &["commit", "-qam", "configured part input"]);
    let (plan, output) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{plan}");
    assert_eq!(names(&plan), ["joined"]);
}

/// The project's folder has a fixed place, so its tracked files keep a changed plan narrow until
/// one of them changes, is deleted, or belongs to one person.
#[test]
fn the_projects_folder_widens_a_changed_plan_only_when_it_changes() {
    let s = Sample::new();
    let root = s.dir.path();
    let target = |name: &str| {
        format!(
            "[target.{name}]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\nselection = \"affected\"\n"
        )
    };
    let default = "[target.d]\nrunner = \"command\"\ncommand = [\"true\"]\n";
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(target("t") + default),
    );
    write(root, ".fastgate/.gitignore", "local/\n");
    let more = target("a").replace("boundary = 'fixture'\n", "");
    write(
        root,
        ".fastgate/boundaries/more.toml",
        &format!("paths = ['more/**']\n{more}"),
    );
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "a folder"]);
    let plan = |what: &str, want: &[&str]| {
        let (doc, out) = s.json(&["plan", "--changed", "HEAD"]);
        assert_eq!(code(&out), 0, "{what}: {doc}");
        assert_eq!(names(&doc), want, "{what}");
    };
    plan("nothing changed", &[]);
    write(root, ".fastgate/local/me.toml", "[test]\nbudget = \"2s\"\n");
    plan("one person's file", &["a", "d", "t"]);
    std::fs::remove_file(root.join(".fastgate/local/me.toml")).expect("removed");
    write(root, ".fastgate/skip.toml", "# an untracked list\n");
    plan("an untracked file", &["a", "d", "t"]);
    std::fs::remove_file(root.join(".fastgate/skip.toml")).expect("removed");
    std::fs::remove_file(root.join(".fastgate/boundaries/more.toml")).expect("removed");
    plan("a deleted file", &["d", "t"]);
}
