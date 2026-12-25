//! Changed-only selection widens on tracked symlinks and on index flags that can hide a change.

use crate::common;
use crate::common::{Sample, code, commit, git, git_command, stdout, write};
use fastgate_workspace::config::test_project;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

/// One boundary of the whole project, with a check for each way to be selected. More options of
/// `main.consumer`, the last one, can stand behind it.
const CHECKS: &str = "paths: ['**']\ncustom:\n  \
    style: { type: lint, run: ['true'], reads: ['*.py'] }\n  \
    other: { type: test, run: [touch, other-proof] }\n  \
    manual: { type: test, run: ['false'], when: asked }\n  \
    consumer:\n    type: test\n    run: [sh, -c, cat value > proof]\n    when: change\n";

fn require_targets(plan: &Value, path: &str, names: &[&str]) {
    let targets = plan["targets"].as_array().expect("planned targets");
    assert_eq!(
        targets
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        names,
        "{plan}"
    );
    for target in targets {
        assert_eq!(
            target["reasons"][0]["kind"], "tracked-link-changed",
            "{plan}"
        );
        assert_eq!(target["reasons"][0]["path"], path, "{plan}");
    }
}

fn retarget(path: &Path, to: &str) {
    fs::remove_file(path).unwrap();
    symlink(to, path).unwrap();
}

/// A recipe is a link to one of two files, and only one of them has a value for `FROM`.
#[test]
fn a_retargeted_config_file_selects_both_automatic_checks() {
    let file = ".fastgate/recipes/place.yaml";
    let checks = format!("{CHECKS}    recipes: [place]\n");
    let sample = Sample::with_config(&[("boundaries/main.yaml", &checks)]);
    let root = sample.dir.path();
    let place = "run: [sh, -c, 'cp ${{FROM:-plain}} value']\nreads: [plain, special]\n\
                 writes: [value]\n";
    write(root, ".gitignore", "/value\n");
    write(root, "plain", "no override");
    write(root, "special", "override");
    write(root, "a.yaml", place);
    write(
        root,
        "b.yaml",
        &format!("{place}env: {{ FROM: special }}\n"),
    );
    let link = root.join(file);
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink("../../b.yaml", &link).unwrap();
    commit(root, "a recipe behind a link");

    let (run, out) = sample.json(&["run", "main.consumer"]);
    assert_eq!(code(&out), 0, "{run}");
    let old_proof = root.join("proof");
    assert_eq!(fs::read_to_string(&old_proof).unwrap(), "override");
    fs::remove_file(old_proof).unwrap();

    retarget(&link, "../../a.yaml");
    let (plan, out) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{plan}");
    require_targets(&plan, file, &["main.consumer", "main.other"]);
    let text = sample.run(&["plan", "--changed", "HEAD"]);
    assert!(stdout(&text).contains(&format!("{file}: a tracked symlink changed")));
    let (lint, out) = sample.json(&["plan", "--changed", "HEAD", "--rung", "lint"]);
    assert_eq!(code(&out), 0, "{lint}");
    require_targets(&lint, file, &["main.style"]);
    let (run, out) = sample.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{run}");
    assert_eq!(
        fs::read_to_string(root.join("proof")).unwrap(),
        "no override"
    );
    assert!(root.join("other-proof").is_file());
}

#[test]
fn retargeting_an_in_tree_working_directory_selects_its_consumer() {
    let checks = "paths: ['**']\ncustom:\n  consumer:\n    type: test\n    root: pivot\n    \
                  run: [sh, -c, cat value > ../proof]\n    when: change\n";
    let sample = Sample::with_config(&[
        ("boundaries/main.yaml", checks),
        (".fastignore", "/pivot\n"),
    ]);
    let root = sample.dir.path();
    for name in ["old", "new"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("value"), name).unwrap();
    }
    let pivot = root.join("pivot");
    symlink("old", &pivot).unwrap();
    commit(root, "cwd through a link");
    let (clean, out) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{clean}");
    assert_eq!(clean["outcome"], "nothing-changed");

    retarget(&pivot, "new");
    let (plan, out) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{plan}");
    require_targets(&plan, "pivot", &["main.consumer"]);
    let (run, out) = sample.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{run}");
    assert_eq!(fs::read_to_string(root.join("proof")).unwrap(), "new");
}

#[test]
fn adding_retyping_and_removing_a_link_outside_the_project_widen_selection() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let project = root.join("project");
    let checks = "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], when: change }\n";
    test_project::write(&project, &[("boundaries/main.yaml", checks)]);
    git(root, &["add", "project"]);
    git(root, &["commit", "-qm", "nested project"]);
    let path = "pivot\n";
    let link = root.join(path);
    symlink("absent", &link).unwrap();
    git(root, &["add", "--", path]);
    fs::remove_file(&link).unwrap();
    let plan = |base| {
        let out = sample.run_in(&project, &["plan", "--changed", base, "--json"], &[]);
        let plan: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(code(&out), 0, "{plan}");
        require_targets(&plan, path, &["main.t"]);
    };
    plan("HEAD");
    symlink("absent", &link).unwrap();
    git(root, &["commit", "-qm", "add link"]);
    fs::remove_file(&link).unwrap();
    // Git can treat an ordinary file containing the old link text as an unchanged link.
    git(root, &["config", "core.symlinks", "false"]);
    fs::write(&link, "absent").unwrap();
    plan("HEAD");
    fs::remove_file(&link).unwrap();
    git(root, &["commit", "-qam", "remove link"]);
    plan("HEAD~1");
}

const HIDDEN: &str = r#"
paths: ["a 'hidden' file"]
custom:
  consumer: { type: test, run: [grep, -qx, good, "a 'hidden' file"], when: change }
"#;
const UNRELATED: &str = "paths: [other/**]\ncustom:\n  \
    other: { type: test, run: ['true'] }\n  \
    manual: { type: test, run: ['false'], when: asked }\n";

/// Git's diff cannot see an edit behind an assume-unchanged or skip-worktree flag, as in a sparse
/// checkout. A changed-only run warns, names the flag and how to clear it, and selects every
/// automatic target: also an affected-only one that owns the hidden file, never an opt-in one.
#[test]
fn hidden_index_flags_warn_and_select_every_automatic_target() {
    let sample = Sample::with_config(&[
        ("boundaries/input.yaml", HIDDEN),
        ("boundaries/unrelated.yaml", UNRELATED),
    ]);
    let root = sample.dir.path();
    let path = "a 'hidden' file";
    let hidden = root.join(path);
    fs::write(&hidden, "good\n").unwrap();
    git(root, &["add", "--", ".fastgate", path]);
    git(root, &["commit", "-qm", "tracked file"]);
    let warned = |doc: &Value, flags: &[&str]| {
        let clear = flags
            .iter()
            .map(|flag| format!("git update-index --no-{flag} -- 'a '\\''hidden'\\'' file'"))
            .collect::<Vec<_>>()
            .join(" && ");
        let diags = doc["diagnostics"].as_array().expect("diagnostics");
        let diag = diags.iter().find(|d| d["code"] == "FG3007");
        let diag = diag.unwrap_or_else(|| panic!("no FG3007 warning: {doc}"));
        assert_eq!(diag["severity"], "warning", "{doc}");
        let cause = diag["cause"].as_str().expect("diagnostic cause");
        assert!(
            cause.contains(path) && flags.iter().all(|flag| cause.contains(flag)),
            "{doc}"
        );
        assert_eq!(diag["next"], clear, "{doc}");
    };
    for flags in [
        &["assume-unchanged"][..],
        &["skip-worktree"],
        &["skip-worktree", "assume-unchanged"],
    ] {
        for flag in flags {
            git(root, &["update-index", &format!("--{flag}"), "--", path]);
        }
        fs::write(&hidden, format!("{flags:?} hides this edit")).unwrap();
        let (plan, out) = sample.json(&["plan", "--changed", "HEAD"]);
        assert_eq!(code(&out), 0, "{plan}");
        warned(&plan, flags);
        let targets = plan["targets"].as_array().expect("planned targets");
        let names: Vec<_> = targets
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["input.consumer", "unrelated.other"], "{plan}");
        for target in targets {
            assert_eq!(target["reasons"][0]["kind"], "hidden-index-entry", "{plan}");
            assert_eq!(target["reasons"][0]["path"], path, "{plan}");
        }
        let (run, out) = sample.json(&["run", "--changed", "HEAD"]);
        assert_eq!(
            code(&out),
            1,
            "the hidden edit breaks `input.consumer`: {run}"
        );
        warned(&run, flags);
        for flag in flags {
            git(root, &["update-index", &format!("--no-{flag}"), "--", path]);
        }
        let (doc, out) = sample.json(&["plan", "--changed", "HEAD"]);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["paths"][0]["path"], path, "{doc}");
        fs::write(&hidden, "good\n").unwrap();
    }
    // A sparse checkout leaves a skip-worktree entry off the disk.
    git(root, &["update-index", "--skip-worktree", "--", path]);
    fs::remove_file(&hidden).unwrap();
    let (plan, out) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{plan}");
    warned(&plan, &["skip-worktree"]);
}

#[test]
fn changed_plan_and_run_refuse_unmerged_paths_even_when_the_link_is_absent() {
    let sample = Sample::with_config(&[
        ("boundaries/main.yaml", CHECKS),
        (".fastignore", "/pivot\n/other.txt\n"),
    ]);
    let root = sample.dir.path();
    git(root, &["add", ".fastgate", ".fastignore"]);
    git(
        root,
        &["commit", "-qm", "ignore both conflict paths for selection"],
    );
    git(root, &["branch", "other"]);
    for branch in ["main", "other"] {
        git(root, &["switch", "--quiet", branch]);
        symlink(branch, root.join("pivot")).unwrap();
        fs::write(root.join("other.txt"), branch).unwrap();
        git(root, &["add", "pivot", "other.txt"]);
        git(root, &["commit", "-qm", "add different targets and text"]);
    }
    git(root, &["switch", "--quiet", "main"]);
    let merged = git_command(root, &["merge", "--no-edit", "other"])
        .output()
        .unwrap();
    assert_eq!(code(&merged), 1, "{}", common::stderr(&merged));
    fs::remove_file(root.join("pivot")).unwrap();
    let stages = git_command(root, &["ls-files", "--unmerged", "--", "pivot"])
        .output()
        .unwrap();
    assert!(
        stdout(&stages)
            .lines()
            .any(|line| line.starts_with("120000 "))
    );

    for command in ["plan", "run"] {
        let (doc, out) = sample.json(&[command, "--changed", "HEAD~1"]);
        assert_eq!(code(&out), 3, "{doc}");
        let diag = &doc["diagnostics"][0];
        assert_eq!(diag["code"], "FG3008", "{doc}");
        let cause = diag["cause"].as_str().unwrap();
        for word in ["resolve", "pivot", "other.txt"] {
            assert!(cause.contains(word), "{doc}");
        }
    }
    git(root, &["add", "-A", "--", "pivot", "other.txt"]);
    let (doc, out) = sample.json(&["plan", "--changed", "HEAD~1"]);
    assert_eq!(code(&out), 0, "{doc}");
}
