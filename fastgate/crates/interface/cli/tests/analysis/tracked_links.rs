//! Changed-only selection widens on tracked symlinks and refuses hidden index changes.

use crate::common;
use crate::common::{Sample, code, git, git_command, stdout};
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
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "[project]\ninclude = [\"a.toml\", \"z.toml\"]\n{TARGETS}\n\
             [[rule]]\npaths = [\"z.toml\"]\nignore = true\n"
        ),
    )
    .unwrap();
    fs::create_dir(root.join("override")).unwrap();
    fs::write(root.join("value"), "no override").unwrap();
    fs::write(root.join("override/value"), "override").unwrap();
    fs::write(root.join("a.toml"), "# empty include\n").unwrap();
    fs::write(
        root.join("b.toml"),
        "[target.consumer]\ncwd = \"override\"\n",
    )
    .unwrap();
    let link = root.join("z.toml");
    symlink("b.toml", &link).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "two fixed includes"]);

    let (run, out) = sample.json(&["run", "consumer"]);
    assert_eq!(code(&out), 0, "{run}");
    let old_proof = root.join("override/proof");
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
    fs::write(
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
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "cwd through a link"]);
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
    fs::write(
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

#[test]
fn changed_plan_and_run_refuse_hidden_index_flags_with_a_clear_command() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let path = "a 'hidden' file";
    let hidden = root.join(path);
    fs::write(&hidden, "before").unwrap();
    git(root, &["add", "--", path]);
    git(root, &["commit", "-qm", "tracked file"]);
    for (flags, commands) in [
        (&["assume-unchanged"][..], &["plan"][..]),
        (&["skip-worktree"], &["plan"]),
        (&["skip-worktree", "assume-unchanged"], &["plan", "run"]),
    ] {
        for flag in flags {
            git(root, &["update-index", &format!("--{flag}"), "--", path]);
        }
        fs::write(&hidden, format!("{flags:?} hides this edit")).unwrap();
        let clear = flags
            .iter()
            .map(|flag| format!("git update-index --no-{flag} -- 'a '\\''hidden'\\'' file'"))
            .collect::<Vec<_>>()
            .join(" && ");
        for command in commands {
            let (doc, out) = sample.json(&[command, "--changed", "HEAD"]);
            assert_eq!(code(&out), 3, "{doc}");
            let diag = &doc["diagnostics"][0];
            assert_eq!(diag["code"], "FG3007", "{doc}");
            let cause = diag["cause"].as_str().expect("diagnostic cause");
            assert!(
                cause.contains(path) && flags.iter().all(|flag| cause.contains(flag)),
                "{doc}"
            );
            assert_eq!(diag["next"], clear, "{doc}");
        }
        for flag in flags {
            git(root, &["update-index", &format!("--no-{flag}"), "--", path]);
        }
        let (doc, out) = sample.json(&["plan", "--changed", "HEAD"]);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["paths"][0]["path"], path, "{doc}");
    }
}

#[test]
fn changed_plan_and_run_refuse_unmerged_paths_even_when_the_link_is_absent() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    fs::write(
        &config,
        format!("{TARGETS}\n[[rule]]\npaths = [\"pivot\", \"other.txt\"]\nignore = true\n"),
    )
    .unwrap();
    git(root, &["add", "fastgate.toml"]);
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
