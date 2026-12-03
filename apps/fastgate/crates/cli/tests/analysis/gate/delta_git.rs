//! `--delta-git REF`: `--delta REF` with reuse off, and its root shorthand `fastgate --delta-git`.

use super::{Sample, code, fixture, gate, guard_off, statuses};
use crate::common::{LIGHT_JOBS, git, git_command};
use serde_json::Value;
use std::{fs, path::Path};

const REASON: &str = "reuse is off for --delta-git";
const ENV: [(&str, &str); 2] = [LIGHT_JOBS, ("FASTGATE_CACHE_SAMPLE_BPS", "0")];

/// The fixture with one committed change that the test and typecheck units own.
fn committed_change() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/a.ts"), "export const value = 2;\n").unwrap();
    git(root, &["commit", "-qam", "change a unit's file"]);
    sample
}

fn tsc_checks(root: &Path) -> usize {
    fs::read_to_string(root.join(".git/tsc.checks")).map_or(0, |text| text.lines().count())
}

/// Every cache row of every rung, as (rung, decision, why).
fn decisions(doc: &Value) -> Vec<(usize, String, String)> {
    let rungs = doc["rungs"].as_array().unwrap();
    let rows = rungs.iter().enumerate().flat_map(|(index, rung)| {
        let rows = rung["details"]["cache"].as_array().cloned();
        rows.into_iter().flatten().map(move |row| (index, row))
    });
    rows.map(|(index, row)| {
        let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
        (index, text("decision"), text("why"))
    })
    .collect()
}

/// The document passes the schema `fastgate schema gate` prints, with the mode `delta`.
fn assert_gate_schema(sample: &Sample, doc: &Value) {
    let (schema, out) = sample.json(&["schema", "gate"]);
    assert_eq!(code(&out), 0, "{schema}");
    let validator = jsonschema::validator_for(&schema["schema"]).unwrap();
    let errors: Vec<String> = validator.iter_errors(doc).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:#?}\n{doc}");
}

fn assert_bypassed(doc: &Value, like: &Value) {
    assert_eq!(doc["mode"], "delta", "{doc}");
    assert_eq!(doc["base_ref"], "HEAD~1", "{doc}");
    assert_eq!(doc["base"], like["base"], "{doc}");
    assert_eq!(statuses(doc), statuses(like), "{doc}");
    let rows = decisions(doc);
    let rungs: Vec<usize> = rows.iter().map(|(rung, _, _)| *rung).collect();
    assert!(rungs.contains(&1) && rungs.contains(&2), "{doc}");
    for (rung, decision, why) in rows {
        assert_eq!(
            (decision.as_str(), why.as_str()),
            ("bypassed", REASON),
            "rung {rung}: {doc}"
        );
    }
}

#[test]
fn delta_git_selects_the_committed_change_and_reuses_nothing() {
    if guard_off() {
        return;
    }
    let sample = committed_change();
    let root = sample.dir.path();
    gate(&sample, &["--delta", "HEAD~1"], 0);
    let reused = gate(&sample, &["--delta", "HEAD~1"], 0);
    assert_eq!(statuses(&reused), ["no-work", "passed", "passed", "passed"]);
    assert_eq!(
        reused["rungs"][2]["details"]["cache"][0]["decision"], "hit",
        "{reused}"
    );
    let checks = tsc_checks(root);
    let fresh = gate(&sample, &["--delta-git", "HEAD~1"], 0);
    assert_bypassed(&fresh, &reused);
    assert_gate_schema(&sample, &fresh);
    assert_eq!(tsc_checks(root), checks + 1, "the typecheck ran");
    let (short, out) = sample.json_env(&["--delta-git", "HEAD~1"], &ENV);
    assert_eq!(code(&out), 0, "{short}");
    assert_eq!(short["command"], fresh["command"], "{short}");
    assert_bypassed(&short, &reused);
    assert_eq!(tsc_checks(root), checks + 2, "the shorthand ran it too");
}

/// Every file under the home's project cache folders, relative to `cache/`.
fn cached_files(sample: &Sample) -> Vec<String> {
    fn walk(dir: &Path, top: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                walk(&path, top, out);
            } else {
                out.push(path.strip_prefix(top).unwrap().display().to_string());
            }
        }
    }
    let top = sample.home.path().join("fastgate/cache");
    let mut out = Vec::new();
    walk(&top, &top, &mut out);
    out
}

fn verdicts(files: &[String]) -> Vec<&String> {
    let stores = ["results", "tree", "lint", "testcode"];
    files
        .iter()
        .filter(|file| {
            file.split('/')
                .nth(1)
                .is_some_and(|share| stores.contains(&share))
        })
        .collect()
}

#[test]
fn delta_git_creates_no_verdict_store() {
    if guard_off() {
        return;
    }
    let sample = committed_change();
    gate(&sample, &["--delta-git", "HEAD~1"], 0);
    let files = cached_files(&sample);
    assert!(verdicts(&files).is_empty(), "{files:#?}");
    gate(&sample, &["--delta", "HEAD~1"], 0);
    let files = cached_files(&sample);
    assert!(
        verdicts(&files)
            .iter()
            .any(|file| file.contains("/results/")),
        "the same gate with reuse stores its passes here: {files:#?}"
    );
}

#[test]
fn fresh_gate_work_only_schedules_maintenance_when_reuse_is_enabled() {
    if guard_off() {
        return;
    }
    let sample = committed_change();
    let runs = sample.home.path().join("fastgate/runs");
    let scheduled = || {
        fs::read_dir(&runs)
            .unwrap()
            .any(|entry| entry.unwrap().path().join(".automatic-prune").is_file())
    };
    for args in [&["--all", "--no-cache"][..], &["--delta-git", "HEAD~1"]] {
        gate(&sample, args, 0);
        assert!(!scheduled(), "{args:?} scheduled store maintenance");
    }
    let mut env = ENV.to_vec();
    env.push(("CTL_MERGE", "1"));
    let (doc, out) = sample.json_env(&["gate", "--all"], &env);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(!scheduled(), "landing scheduled store maintenance");

    gate(&sample, &["--all"], 0);
    assert!(
        scheduled(),
        "a fresh gate with reuse should schedule maintenance"
    );
}

#[test]
fn an_unresolved_ref_exits_3_before_any_rung() {
    let sample = committed_change();
    let doc = gate(&sample, &["--delta-git", "no-such-ref"], 3);
    assert_eq!(statuses(&doc), ["not-run"; 4], "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3002", "{doc}");
}

/// A depth-1 clone of the fixture whose `origin/side` forked below the cut, so the clone holds no
/// commit the side branch and `main` share.
fn shallow_clone(sample: &Sample) -> tempfile::TempDir {
    let root = sample.dir.path();
    git(root, &["checkout", "-qb", "side", "HEAD~1"]);
    fs::write(root.join("side.txt"), "side\n").unwrap();
    git(root, &["add", "side.txt"]);
    git(root, &["commit", "-qm", "side"]);
    git(root, &["checkout", "-q", "main"]);
    let parent = tempfile::tempdir().unwrap();
    let url = format!("file://{}", root.display());
    let args = [
        "clone",
        "-q",
        "--depth=1",
        "--no-single-branch",
        &url,
        "clone",
    ];
    assert!(
        git_command(parent.path(), &args)
            .status()
            .unwrap()
            .success()
    );
    parent
}

#[test]
fn a_shallow_clone_without_the_merge_base_exits_3_with_the_command_that_deepens_it() {
    let sample = committed_change();
    let parent = shallow_clone(&sample);
    let clone = parent.path().join("clone");
    let words = ["gate", "--delta-git", "origin/side", "--json"];
    let out = sample.run_in(&clone, &words, &ENV);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(statuses(&doc), ["not-run"; 4], "{doc}");
    let diagnostic = &doc["diagnostics"][0];
    assert_eq!(diagnostic["code"], "FG3012", "{doc}");
    assert_eq!(diagnostic["next"], "git fetch --unshallow", "{doc}");
    assert!(
        diagnostic.to_string().contains("git fetch --deepen=<n>"),
        "{doc}"
    );
    git(&clone, &["fetch", "-q", "--unshallow"]);
    let out = sample.run_in(
        &clone,
        &["plan", "--changed", "origin/side", "--json"],
        &ENV,
    );
    assert_eq!(
        code(&out),
        0,
        "the full history has the merge base: {out:?}"
    );
}
