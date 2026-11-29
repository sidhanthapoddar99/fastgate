//! Inputs without a Git comparison still reach their consumers in changed plans and runs.

mod common;

use common::{Sample, code, git};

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
    std::fs::write(root.join("fast-gate.toml"), config).expect("config");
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
    let project = root.join("fast-gate.toml");
    std::fs::write(&project, target).expect("config");
    git(root, &["commit", "-qam", "tracked configuration"]);
    let (clean, out) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{clean}");
    assert!(names(&clean).is_empty());

    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(root.join(".git/info/exclude"))
        .expect("fixture ignore file")
        .write_all(b"fast-gate.local.toml\n")
        .expect("ignore local settings");
    std::fs::write(
        root.join("fast-gate.local.toml"),
        "[defaults]\nbudget = \"2s\"\n",
    )
    .expect("local override");
    let (local, out) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{local}");
    assert_eq!(names(&local), ["t"]);
    std::fs::remove_file(root.join("fast-gate.local.toml")).expect("remove override fixture");
    std::fs::write(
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
fn an_ignored_step_input_still_selects_its_consumer() {
    let s = Sample::new();
    let root = s.dir.path();
    std::fs::write(
        root.join("fast-gate.toml"),
        r#"[target.consumer]
runner = "command"
command = ["touch", "proof"]
selection = "affected"
needs = ["prepare"]
[target.unrelated]
runner = "command"
command = ["false"]
selection = "affected"
[step.prepare]
command = ["true"]
inputs = ["generated/file"]
[[rule]]
paths = ["unrelated.md"]
ignore = true
"#,
    )
    .expect("config");
    std::fs::create_dir(root.join("generated")).expect("ignored directory");
    std::fs::write(root.join("generated/file"), "outside Git").expect("input");
    std::fs::write(root.join(".gitignore"), ".git-fixture-home/\ngenerated/\n")
        .expect("ignore rules");
    std::fs::write(root.join("unrelated.md"), "before").expect("tracked file");
    git(
        root,
        &["add", "fast-gate.toml", ".gitignore", "unrelated.md"],
    );
    git(root, &["commit", "-qm", "test selection"]);
    std::fs::write(root.join("unrelated.md"), "after").expect("only change Git sees");
    let (plan, out) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{plan}");
    assert_eq!(names(&plan), ["consumer"]);
    assert_eq!(plan["targets"][0]["reasons"][0]["kind"], "unverified-input");
    let (run, out) = s.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{run}");
    assert!(root.join("proof").is_file());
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
    std::fs::write(root.join("fast-gate.toml"), config).expect("project");
    std::fs::write(root.join("note.md"), "before").expect("tracked note");
    git(root, &["add", "fast-gate.toml", "note.md"]);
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
