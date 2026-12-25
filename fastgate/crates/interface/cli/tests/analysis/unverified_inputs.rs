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
fn an_ignored_step_input_still_selects_its_consumer() {
    let s = Sample::new();
    let root = s.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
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
    write(root, "generated/file", "outside Git");
    write(root, ".gitignore", ".git-fixture-home/\ngenerated/\n");
    std::fs::write(root.join("unrelated.md"), "before").expect("tracked file");
    git(
        root,
        &[
            "add",
            "fastgate.toml",
            ".fastgate",
            ".gitignore",
            "unrelated.md",
        ],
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
fn tracked_inputs_select_their_consumers_even_when_a_rule_ignores_them() {
    let s = Sample::new();
    let root = s.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"[target.consumer]
runner = "command"
command = ["touch", "proof"]
selection = "affected"
needs = ["prepare"]
[target.rust]
runner = "rust"
manifest = "linked.toml"
selection = "affected"
[step.prepare]
command = ["true"]
inputs = ["input.txt"]
[[rule]]
paths = ["input.txt", "linked.toml", "Cargo*.toml"]
ignore = true
"#,
    )
    .expect("config");
    std::fs::write(root.join("input.txt"), "before").expect("step input");
    for name in ["Cargo.toml", "Cargo2.toml"] {
        std::fs::write(root.join(name), "[workspace]\n").expect("Cargo input");
    }
    let alias = root.join("linked.toml");
    std::os::unix::fs::symlink("Cargo.toml", &alias).expect("manifest alias");
    git(
        root,
        &[
            "add",
            "fastgate.toml",
            ".fastgate",
            "input.txt",
            "linked.toml",
            "Cargo.toml",
            "Cargo2.toml",
        ],
    );
    git(root, &["commit", "-qm", "declared tracked inputs"]);

    std::fs::write(root.join("input.txt"), "after").expect("ignored change");
    let (plan, output) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{plan}");
    assert_eq!(names(&plan), ["consumer"]);
    let (run, output) = s.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{run}");
    assert!(root.join("proof").is_file());
    std::fs::remove_file(root.join("proof")).expect("run proof fixture");
    std::fs::write(root.join("input.txt"), "before").expect("restore input fixture");

    std::fs::write(root.join("Cargo.toml"), "[workspace]\n# changed\n").expect("manifest edit");
    let (plan, output) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{plan}");
    assert_eq!(names(&plan), ["rust"]);
    std::fs::write(root.join("Cargo.toml"), "[workspace]\n").expect("restore manifest fixture");
    std::fs::remove_file(&alias).expect("replace alias fixture");
    std::os::unix::fs::symlink("Cargo2.toml", &alias).expect("repoint the tracked alias");
    let (plan, output) = s.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{plan}");
    assert_eq!(names(&plan), ["consumer", "rust"]);
    assert_eq!(
        plan["targets"][0]["reasons"][0]["kind"],
        "tracked-link-changed"
    );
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

#[test]
fn a_changed_intermediate_input_link_reaches_its_consumer() {
    use std::fs;
    use std::os::unix::fs::symlink;

    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"[target.consumer]
runner = "command"
command = ["sh", "-c", "cat input.link > proof"]
selection = "affected"
needs = ["prepare"]
[step.prepare]
command = ["true"]
inputs = ["input.link"]
[[rule]]
paths = ["alias.link"]
ignore = true
"#,
    )
    .expect("config");
    fs::write(root.join("old.txt"), "old").unwrap();
    fs::write(root.join("new.txt"), "new").unwrap();
    symlink("alias.link", root.join("input.link")).unwrap();
    let alias = root.join("alias.link");
    symlink("old.txt", &alias).unwrap();
    git(
        root,
        &[
            "add",
            "fastgate.toml",
            ".fastgate",
            "old.txt",
            "new.txt",
            "input.link",
            "alias.link",
        ],
    );
    git(root, &["commit", "-qm", "tracked input link chain"]);

    let (plan, output) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{plan}");
    assert!(names(&plan).is_empty(), "{plan}");

    fs::remove_file(&alias).unwrap();
    symlink("new.txt", alias).unwrap();
    let (plan, output) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{plan}");
    assert_eq!(names(&plan), ["consumer"]);
    let (run, output) = sample.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{run}");
    assert_eq!(fs::read_to_string(root.join("proof")).unwrap(), "new");
}

#[test]
fn replacing_a_tracked_link_with_a_directory_selects_its_consumer() {
    use std::fs;
    use std::os::unix::fs::symlink;

    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"[target.consumer]
runner = "command"
command = ["sh", "-c", "cat pivot/../payload.txt > proof"]
selection = "affected"
needs = ["prepare"]
[step.prepare]
command = ["true"]
inputs = ["pivot/../payload.txt"]
[[rule]]
paths = ["pivot"]
ignore = true
"#,
    )
    .expect("config");
    write(root, "other/branch/keep.txt", "keep");
    fs::write(root.join("other/payload.txt"), "through the link").unwrap();
    fs::write(root.join("payload.txt"), "at the root").unwrap();
    let pivot = root.join("pivot");
    symlink("other/branch", &pivot).unwrap();
    git(
        root,
        &[
            "add",
            "fastgate.toml",
            ".fastgate",
            "other",
            "payload.txt",
            "pivot",
        ],
    );
    git(root, &["commit", "-qm", "track the path through pivot"]);

    let (plan, out) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{plan}");
    assert!(names(&plan).is_empty(), "{plan}");

    fs::remove_file(&pivot).unwrap();
    fs::create_dir(&pivot).unwrap();
    let (plan, out) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{plan}");
    assert_eq!(names(&plan), ["consumer"], "{plan}");
    let (run, out) = sample.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{run}");
    assert_eq!(
        fs::read_to_string(root.join("proof")).unwrap(),
        "at the root"
    );
}

fn step_tree() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let mut config = String::from("[[rule]]\npaths = ['**']\nignore = true\n");
    for (name, input) in [("folder", "data"), ("pattern", "data/**/*.json")] {
        config.push_str(&format!(
            "[target.{name}]\nrunner='command'\ncommand=['true']\nselection='affected'\nneeds=['{name}']\n\
             [step.{name}]\ncommand=['true']\ninputs=['{input}']\n"
        ));
    }
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    write(root, ".gitignore", ".git-fixture-home/\n/data/local/\n");
    write(root, "notes.md", "before");
    write(root, "data/nested/input.json", "before");
    write(root, "data/nested/info.txt", "before");
    crate::common::commit(root, "a folder and a step glob");
    sample
}

fn selected(sample: &Sample, want: &[&str]) {
    let (doc, output) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&output), 0, "{doc}");
    assert_eq!(names(&doc), want, "{doc}");
}

#[test]
fn step_tree_inputs_compare_changed_paths_even_when_ownership_ignores_them() {
    let sample = step_tree();
    sample.write("notes.md", "after");
    selected(&sample, &[]);
    sample.write("data/nested/info.txt", "after");
    selected(&sample, &["folder"]);
    sample.write("data/nested/input.json", "after");
    selected(&sample, &["folder", "pattern"]);
}

#[test]
fn step_tree_inputs_count_removed_and_new_files() {
    let sample = step_tree();
    let path = sample.dir.path().join("data/nested/input.json");
    std::fs::remove_file(path).unwrap();
    selected(&sample, &["folder", "pattern"]);
    sample.write("data/nested/input.json", "before");
    selected(&sample, &[]);
    sample.write("data/new.json", "new");
    selected(&sample, &["folder", "pattern"]);
}

#[test]
fn step_tree_inputs_keep_hidden_members_unverified() {
    let sample = step_tree();
    sample.write("data/local/new.json", "invisible to Git");
    selected(&sample, &["folder", "pattern"]);
}

#[test]
fn step_tree_inputs_keep_linked_members_unverified() {
    let sample = step_tree();
    let root = sample.dir.path();
    sample.write("source/input.json", "before");
    std::os::unix::fs::symlink("../source", root.join("data/alias")).unwrap();
    crate::common::commit(root, "a tracked alias in the input tree");
    sample.write("source/input.json", "after");
    selected(&sample, &["folder", "pattern"]);
}

#[test]
fn step_tree_inputs_count_a_staged_directory_link_deletion() {
    let sample = step_tree();
    let root = sample.dir.path();
    sample.write("source/input.json", "before");
    std::os::unix::fs::symlink("../source", root.join("data/alias")).unwrap();
    crate::common::commit(root, "track a folder link");
    git(root, &["rm", "data/alias"]);
    selected(&sample, &["folder", "pattern"]);
}
