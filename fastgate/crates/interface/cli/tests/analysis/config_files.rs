//! What an edit of a file in `.fastgate/` selects, and what a gate and a check say about the files
//! there that Git does not hold.

use crate::common::{Sample, code, commit, git, git_command, guard_off, write};
use serde_json::Value;
use std::fs;

const FRONT: &str = "paths: [web/**]\nuses: [base]\ncustom:\n  \
                     ui: { type: test, run: ['true'], reads: [], recipes: [site] }\n";
const SIDE: &str = "paths: [side/**]\ncustom:\n  ui: { type: test, run: ['true'], reads: [] }\n";
const FILES: [(&str, &str); 5] = [
    (
        ".fastgate/fastgate.yaml",
        "gate: { without: [lint, typecheck] }\n",
    ),
    (".fastgate/boundaries/front.yaml", FRONT),
    (".fastgate/boundaries/side.yaml", SIDE),
    (".fastgate/boundaries/base.yaml", "paths: [base/**]\n"),
    (
        ".fastgate/recipes/site.yaml",
        "run: [sh, -c, 'mkdir -p out; echo > out/made']\nreads: [web/input]\nwrites: [out/**]\n",
    ),
];

/// Two boundaries with a check each. The first also uses the files of a third, and a recipe.
fn project() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::remove_file(root.join("fastgate.toml")).expect("the old config");
    fs::remove_dir_all(root.join(".fastgate")).expect("the old folder");
    for (file, text) in FILES {
        write(root, file, text);
    }
    write(root, ".fastgate/.gitignore", "local/\n");
    write(root, ".gitignore", "out/\n");
    for code in ["web/input", "side/input", "base/input"] {
        write(root, code, "one\n");
    }
    commit(root, "the config");
    sample
}

fn planned(sample: &Sample, more: &[&str]) -> Vec<String> {
    let args = [&["plan", "--changed", "HEAD"], more].concat();
    let (doc, out) = sample.json(&args);
    assert_eq!(code(&out), 0, "{doc:#}");
    let targets = doc["targets"].as_array().expect("the checks").iter();
    let named = targets.map(|target| target["name"].as_str().expect("a name").to_owned());
    named.collect()
}

#[test]
fn an_edit_of_a_config_file_selects_the_checks_that_use_it_and_no_other() {
    let sample = project();
    let root = sample.dir.path();
    let (front, side, both) = (
        &["front.ui"][..],
        &["side.ui"][..],
        &["front.ui", "side.ui"][..],
    );
    assert!(planned(&sample, &[]).is_empty());
    for (at, expected) in [(0, both), (1, front), (2, side), (3, front), (4, front)] {
        let (file, text) = FILES[at];
        write(root, file, &format!("{text}# edited\n"));
        assert_eq!(planned(&sample, &[]), expected, "{file}");
        write(root, file, text);
    }
    write(
        root,
        ".fastgate/boundaries/new.yaml",
        &SIDE.replace("side", "new"),
    );
    assert_eq!(planned(&sample, &[]), ["new.ui"], "a new boundary");
    fs::remove_file(root.join(".fastgate/boundaries/new.yaml")).expect("the new file");
    fs::remove_file(root.join(FILES[2].0)).expect("a boundary");
    assert!(
        planned(&sample, &[]).is_empty(),
        "its check is gone with it"
    );
    write(root, FILES[2].0, SIDE);
    let given = planned(&sample, &["--set", "checks.fail-fast=false"]);
    assert_eq!(given, both, "a value of this run alone");
    write(
        root,
        ".fastgate/local/fastgate.yaml",
        "checks: { limit: 5m }\n",
    );
    assert_eq!(
        planned(&sample, &[]),
        both,
        "a value of this checkout alone"
    );
}

fn told(doc: &Value, code: &str) -> Vec<String> {
    let all = doc["diagnostics"].as_array().expect("a list").iter();
    let of = all.filter(|one| one["code"] == code);
    of.map(|one| one["cause"].as_str().expect("a cause").to_owned())
        .collect()
}

#[test]
fn a_config_file_for_one_checkout_alone_is_kept_out_of_git() {
    let sample = project();
    let root = sample.dir.path();
    let local = ".fastgate/local/boundaries/side.yaml";
    write(root, local, "limit: 5m\n");
    let check = || sample.json(&["check"]).0;
    assert!(told(&check(), "FG2026").is_empty(), "Git ignores it");
    fs::remove_file(root.join(".fastgate/.gitignore")).expect("the ignore file");
    let said = told(&check(), "FG2026");
    assert!(said.iter().any(|text| text.contains(local)), "{said:?}");
    git(root, &["add", "--", local]);
    let said = told(&check(), "FG2026");
    assert!(
        said.iter().any(|text| text.starts_with("Git tracks")),
        "{said:?}"
    );
}

#[test]
fn an_exact_gate_wants_every_config_file_in_the_commit() {
    if guard_off() {
        return;
    }
    let sample = project();
    let root = sample.dir.path();
    let out = git_command(root, &["rev-parse", "HEAD"]).output().unwrap();
    let head = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    let gate = || sample.json(&["gate", "--all", "--exact", &head]);

    write(root, ".fastgate/local/boundaries/side.yaml", "limit: 5m\n");
    let (doc, out) = gate();
    assert_eq!(code(&out), 0, "{doc:#}");
    let said = told(&doc, "FG2058");
    assert!(
        said.iter().any(|text| text.contains("boundary `side`")),
        "{doc:#}"
    );

    let exclude = root.join(".git/info/exclude");
    let known = fs::read_to_string(&exclude).expect("what the sample leaves out");
    fs::write(exclude, format!("{known}\nhidden.yaml\n")).expect("one name more");
    let hidden = ".fastgate/boundaries/hidden.yaml";
    write(root, hidden, "paths: [hidden/**]\n");
    let (doc, out) = gate();
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(
        doc["diagnostics"][0].to_string().contains(hidden),
        "{doc:#}"
    );
}
