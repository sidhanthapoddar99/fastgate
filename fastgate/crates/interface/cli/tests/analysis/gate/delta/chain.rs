//! A gate over a branch of several commits: it selects from the branch's base, and runs only what
//! changed since each target last passed.

use super::super::{gate, guard_off};
use crate::common::kinds::kind;
use crate::common::{Sample, commit, git, target, write};
use serde_json::Value;
use std::fs;

/// A check that passes while the first line of `app/<name>.txt` says `ok`, and adds its name to
/// `.git/ran` each time it runs. It reads `app/shared.txt` too.
fn unit(name: &str) -> (String, String) {
    let command = format!(r#"echo {name} >> .git/ran; test "$(head -n 1 app/{name}.txt)" = ok"#);
    let text = format!(
        "paths: [app/{name}.txt]\nuses: [shared]\n\
         custom:\n  ok: {{ type: test, run: [/bin/sh, -c, '{command}'], reads: [] }}\n"
    );
    (format!("boundaries/{name}.yaml"), text)
}

/// A repository with three checks, on the branch `work` that starts at `main`.
struct Branch(Sample);

impl Branch {
    fn new() -> Self {
        let units = ["one", "two", "three"].map(unit);
        let own = units.iter().map(|(name, text)| (&**name, &**text));
        let files = [
            ("fastgate.yaml", "gate: { without: [lint, typecheck] }\n"),
            ("boundaries/shared.yaml", "paths: [app/shared.txt]\n"),
        ];
        let files: Vec<_> = files.into_iter().chain(own).collect();
        let branch = Self(Sample::with_config(&files));
        branch.0.machine("cpu=1 memory=512MiB");
        for name in ["one", "two", "three", "shared"] {
            write(branch.0.dir.path(), &format!("app/{name}.txt"), "ok\n");
        }
        commit(branch.0.dir.path(), "three checks");
        branch.git(&["checkout", "-qb", "work"]);
        branch
    }

    fn git(&self, args: &[&str]) {
        git(self.0.dir.path(), args);
    }

    /// Commits `text` as the whole of `app/<name>.txt`.
    fn commit(&self, name: &str, text: &str) {
        write(self.0.dir.path(), &format!("app/{name}.txt"), text);
        commit(self.0.dir.path(), &format!("{name}: {text}"));
    }

    /// Gates the branch against `main`, and returns its test rung with the names of the targets
    /// whose command ran.
    fn gate(&self, expected: i32) -> (Value, Vec<String>) {
        let ran = self.0.dir.path().join(".git/ran");
        let _ = fs::remove_file(&ran);
        let doc = gate(&self.0, &["--delta", "main"], expected);
        let ran = fs::read_to_string(ran).unwrap_or_default();
        let mut ran: Vec<String> = ran.lines().map(str::to_owned).collect();
        ran.sort();
        (kind(&doc, "tests").clone(), ran)
    }
}

/// The names of the targets a test rung selected and answered from a stored pass.
fn reused(tests: &Value) -> Vec<&str> {
    let mut names: Vec<&str> = tests["targets"]
        .as_array()
        .unwrap_or_else(|| panic!("a test rung with targets: {tests:#}"))
        .iter()
        .filter(|target| target["reused"]["origin"].is_string())
        .map(|target| target["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn a_commit_after_a_pass_runs_only_what_it_reaches() {
    if guard_off() {
        return;
    }
    let branch = Branch::new();
    for (name, text) in [
        ("one", "ok\nA\n"),
        ("two", "ok\nB\n"),
        ("one", "ok\nC\n"),
        ("two", "ok\nD\n"),
    ] {
        branch.commit(name, text);
    }
    let (at_d, ran) = branch.gate(0);
    assert_eq!(ran, ["one", "two"], "{at_d:#}");

    branch.commit("three", "ok\nE\n");
    let (at_e, ran) = branch.gate(0);
    assert_eq!(ran, ["three"], "{at_e:#}");
    assert_eq!(reused(&at_e), ["one.ok", "two.ok"], "{at_e:#}");

    branch.commit("shared", "ok\nF\n");
    let (at_f, ran) = branch.gate(0);
    assert_eq!(
        ran,
        ["one", "three", "two"],
        "each reads the file: {at_f:#}"
    );
}

#[test]
fn a_failed_gate_in_the_middle_passes_neither_its_failure_nor_what_it_never_ran() {
    if guard_off() {
        return;
    }
    let branch = Branch::new();
    branch.commit("one", "ok\nA\n");
    branch.gate(0);
    branch.commit("two", "bad\nB\n");
    let (at_b, ran) = branch.gate(1);
    assert_eq!(ran, ["two"], "{at_b:#}");
    assert_eq!(target(&at_b, "two.ok")["status"], "failed", "{at_b:#}");

    branch.commit("three", "ok\nC\n");
    let (at_c, ran) = branch.gate(1);
    assert_eq!(ran, ["two"], "the failure still stands: {at_c:#}");
    let untouched = &at_c["stopped"]["untouched_targets"];
    assert_eq!(untouched, &serde_json::json!(["three.ok"]), "{at_c:#}");
    assert_eq!(reused(&at_c), ["one.ok"], "{at_c:#}");

    branch.commit("two", "ok\nD\n");
    let (at_d, ran) = branch.gate(0);
    assert_eq!(ran, ["three", "two"], "neither has a pass yet: {at_d:#}");
    assert_eq!(reused(&at_d), ["one.ok"], "{at_d:#}");
}

#[test]
fn a_newer_main_merged_in_runs_only_what_it_changes_for_the_branch() {
    if guard_off() {
        return;
    }
    let branch = Branch::new();
    branch.commit("one", "ok\nA\n");
    branch.gate(0);

    branch.git(&["checkout", "-q", "main"]);
    branch.commit("two", "ok\nmain\n");
    branch.git(&["checkout", "-q", "work"]);
    branch.git(&["merge", "-q", "--no-edit", "main"]);
    let (merged, ran) = branch.gate(0);
    assert!(ran.is_empty(), "main changed nothing one reads: {merged:#}");
    assert_eq!(reused(&merged), ["one.ok"], "{merged:#}");

    branch.git(&["checkout", "-q", "main"]);
    branch.commit("shared", "ok\nmain\n");
    branch.git(&["checkout", "-q", "work"]);
    branch.git(&["merge", "-q", "--no-edit", "main"]);
    let (merged, ran) = branch.gate(0);
    assert_eq!(ran, ["one"], "main changed a file one reads: {merged:#}");
}
