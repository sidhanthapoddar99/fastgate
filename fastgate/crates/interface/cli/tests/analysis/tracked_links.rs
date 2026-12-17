//! Changed-only selection widens on tracked symlinks and on index flags that can hide a change.

use crate::common;
use crate::common::{Sample, code, commit, git, git_command, stdout, write};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

const TARGETS: &str = r#"[target.consumer]
runner = "command"
command = ["sh", "-c", "cat value > proof"]
selection = "affected"
[target.other]
runner = "command"
command = ["touch", "other-proof"]
[target.manual]
runner = "command"
command = ["false"]
selection = "opt-in"
[target.lint]
rung = "lint"
runner = "command"
command = ["true"]
reads = ["*.py"]
"#;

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

#[test]
fn a_retarget_collapsing_two_fixed_includes_selects_both_automatic_targets() {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!(
            "[project]\ninclude = [\"a.toml\", \"z.toml\"]\n{}\n\
             [step.place]\ncommand = [\"sh\", \"-c\", \"cp ${{FROM:-plain}} value\"]\n\
             [[rule]]\npaths = [\"z.toml\"]\nignore = true\n",
            TARGETS.replace(
                "cat value > proof\"]",
                "cat value > proof\"]\nneeds = [\"place\"]"
            )
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/value\n").unwrap();
    fs::write(root.join("plain"), "no override").unwrap();
    fs::write(root.join("special"), "override").unwrap();
    fs::write(root.join("a.toml"), "# empty include\n").unwrap();
    let step = "[step.place]\nenv = { FROM = \"special\" }\n";
    write(root, "b.toml", step);
    let link = root.join("z.toml");
    symlink("b.toml", &link).unwrap();
    commit(root, "two fixed includes");

    let (run, out) = sample.json(&["run", "consumer"]);
    assert_eq!(code(&out), 0, "{run}");
    let old_proof = root.join("proof");
    assert_eq!(fs::read_to_string(&old_proof).unwrap(), "override");
    fs::remove_file(old_proof).unwrap();

    retarget(&link, "a.toml");
    let (plan, out) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{plan}");
    require_targets(&plan, "z.toml", &["consumer", "other"]);
    let text = sample.run(&["plan", "--changed", "HEAD"]);
    assert!(stdout(&text).contains("z.toml: a tracked symlink changed"));
    let (lint, out) = sample.json(&["plan", "--changed", "HEAD", "--rung", "lint"]);
    assert_eq!(code(&out), 0, "{lint}");
    require_targets(&lint, "z.toml", &["lint"]);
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
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"[target.consumer]
runner = "command"
command = ["sh", "-c", "cat value > ../proof"]
selection = "affected"
cwd = "pivot"
[[rule]]
paths = ["pivot"]
ignore = true
"#,
    )
    .unwrap();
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
    require_targets(&plan, "pivot", &["consumer"]);
    let (run, out) = sample.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{run}");
    assert_eq!(fs::read_to_string(root.join("proof")).unwrap(), "new");
}

#[test]
fn adding_retyping_and_removing_a_link_outside_the_project_widen_selection() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    crate::common::write_project(
        project.join("fastgate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\nselection = \"affected\"\n",
    )
    .unwrap();
    git(root, &["add", "project"]);
    git(root, &["commit", "-qm", "nested project"]);
    let path = "pivot\n";
    let link = root.join(path);
    symlink("fastgate.toml", &link).unwrap();
    git(root, &["add", "--", path]);
    fs::remove_file(&link).unwrap();
    let plan = |base| {
        let out = sample.run_in(&project, &["plan", "--changed", base, "--json"], &[]);
        let plan: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(code(&out), 0, "{plan}");
        require_targets(&plan, path, &["t"]);
    };
    plan("HEAD");
    symlink("fastgate.toml", &link).unwrap();
    git(root, &["commit", "-qm", "add link"]);
    fs::remove_file(&link).unwrap();
    // Git can treat an ordinary file containing the old link text as an unchanged link.
    git(root, &["config", "core.symlinks", "false"]);
    fs::write(&link, "fastgate.toml").unwrap();
    plan("HEAD");
    fs::remove_file(&link).unwrap();
    git(root, &["commit", "-qam", "remove link"]);
    plan("HEAD~1");
}

const HIDDEN: &str = r#"[boundary.input]
paths = ["a 'hidden' file"]
[boundary.unrelated]
paths = ["other/**"]
[target.consumer]
boundary = "input"
runner = "command"
command = ["grep", "-qx", "good", "a 'hidden' file"]
selection = "affected"
[target.other]
boundary = "unrelated"
runner = "command"
command = ["true"]
[target.manual]
boundary = "unrelated"
runner = "command"
command = ["false"]
selection = "opt-in"
"#;

/// Git's diff cannot see an edit behind an assume-unchanged or skip-worktree flag, as in a sparse
/// checkout. A changed-only run warns, names the flag and how to clear it, and selects every
/// automatic target: also an affected-only one that owns the hidden file, never an opt-in one.
#[test]
fn hidden_index_flags_warn_and_select_every_automatic_target() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let path = "a 'hidden' file";
    let hidden = root.join(path);
    crate::common::write_test_project(root.join("fastgate.toml"), HIDDEN).unwrap();
    fs::write(&hidden, "good\n").unwrap();
    git(root, &["add", "--", "fastgate.toml", ".fastgate", path]);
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
        assert_eq!(names, ["consumer", "other"], "{plan}");
        for target in targets {
            assert_eq!(target["reasons"][0]["kind"], "hidden-index-entry", "{plan}");
            assert_eq!(target["reasons"][0]["path"], path, "{plan}");
        }
        let (run, out) = sample.json(&["run", "--changed", "HEAD"]);
        assert_eq!(code(&out), 1, "the hidden edit breaks `consumer`: {run}");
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
    let sample = Sample::new();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    crate::common::write_project(
        &config,
        format!("{TARGETS}\n[[rule]]\npaths = [\"pivot\", \"other.txt\"]\nignore = true\n"),
    )
    .unwrap();
    git(root, &["add", "fastgate.toml", ".fastgate"]);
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
