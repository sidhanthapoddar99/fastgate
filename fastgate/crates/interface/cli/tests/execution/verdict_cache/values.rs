//! What a change of the config does to the passes, in complete runs of a project with the form of
//! `.fastgate/`: a pass counts the values that its check uses, and not the files they stand in.

use crate::common::{Sample, commit, document};
use serde_json::Value;

const MAIN: &str = ".fastgate/fastgate.yaml";
const FRONT: &str = ".fastgate/boundaries/front.yaml";
const SIDE: &str = ".fastgate/boundaries/side.yaml";
const BASE: &str = ".fastgate/boundaries/base.yaml";

/// Two boundaries with a check each. The first also uses the files of a third.
const FILES: [(&str, &str); 4] = [
    (MAIN, "checks: { env: { A: one } }\n"),
    (
        FRONT,
        "paths: [web/**]\nuses: [base]\ncustom:\n  ui: { type: test, run: [cat, web/input], reads: [] }\n",
    ),
    (
        SIDE,
        "paths: [side/**]\ncustom:\n  ui: { type: test, run: [cat, side/input], reads: [] }\n",
    ),
    (BASE, "paths: [base/**]\n"),
];

/// The text of a file of the project, with `new` in place of `old`.
fn edited(file: &str, old: &str, new: &str) -> String {
    let known = FILES.into_iter().find(|(name, _)| *name == file);
    let text = known.expect("a file of the project").1;
    assert!(text.contains(old), "{file} holds {old}");
    text.replacen(old, new, 1)
}

fn project() -> Sample {
    let files =
        FILES.map(|(file, text)| (file.strip_prefix(".fastgate/").expect("its folder"), text));
    let sample = Sample::with_config(&files);
    for file in ["web/input", "side/input", "base/input", "notes.md"] {
        sample.write(file, "first");
    }
    commit(sample.dir.path(), "the config");
    sample
}

/// Runs both checks and tells which of them ran, with the whole document.
#[track_caller]
fn ran(sample: &Sample) -> (Vec<String>, Value) {
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", "front.ui", "side.ui"])
        .output()
        .expect("fastgate starts");
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    let targets = doc["targets"].as_array().expect("the checks");
    let fresh = targets.iter().filter(|at| at["cache"]["state"] == "fresh");
    let names = fresh.map(|at| at["name"].as_str().expect("a name").to_owned());
    (names.collect(), doc)
}

#[test]
fn a_changed_value_ends_the_passes_of_the_checks_that_use_it_and_of_no_other() {
    let sample = project();
    assert_eq!(ran(&sample).0, ["front.ui", "side.ui"]);
    assert!(ran(&sample).0.is_empty(), "nothing changed");
    let (front, side, both) = (
        &["front.ui"][..],
        &["side.ui"][..],
        &["front.ui", "side.ui"][..],
    );
    for (file, old, new, expected) in [
        (MAIN, "checks", "# a word\nchecks", &[][..]),
        (MAIN, "checks", "merge: { into: next }\nchecks", &[]),
        (MAIN, "checks", "quiet: [unowned-code]\nchecks", &[]),
        (MAIN, "checks", "strict: [unowned-code]\nchecks", &[]),
        (MAIN, "env", "limit: 5m, env", &[]),
        (MAIN, "one", "two", both),
        (FRONT, "paths", "description: The front.\npaths", &[]),
        (FRONT, "paths", "limit: 4m\npaths", &[]),
        (FRONT, "paths", "env: { B: one }\npaths", front),
        (FRONT, "paths", "reads: [notes.md]\npaths", front),
        (FRONT, "web/**", "web/**, more/**", front),
        (FRONT, "uses: [base]\n", "", front),
        (FRONT, "paths", "reuse: false\npaths", front),
        (FRONT, "cat,", "cat, -u,", front),
        (FRONT, "reads: []", "reads: [], env: { B: two }", front),
        (
            FRONT,
            "reads: []",
            "reads: [], request: { PORT: port }",
            front,
        ),
        (FRONT, "reads: []", "reads: [], wrap: [env]", front),
        (FRONT, "reads: []", "reads: [], looks: [web/new]", front),
        (FRONT, "reads: []", "reads: [], writes: [web/made]", front),
        (FRONT, "web/input]", "input], root: web", front),
        // The same words in another way, the order alone, and which passes count.
        (
            FRONT,
            "web/input]",
            "\"{file}\"], args: { file: web/input }",
            &[],
        ),
        (FRONT, "reads: []", "reads: [], after: [side.ui]", &[]),
        (FRONT, "reads: []", "reads: [], reuse: whole", &[]),
        (BASE, "base/**", "base/**, more/**", front),
        (SIDE, "paths", "env: { B: one }\npaths", side),
    ] {
        sample.write(file, &edited(file, old, new));
        let (names, doc) = ran(&sample);
        assert_eq!(names, expected, "{file} with {new:?}: {doc}");
        commit(sample.dir.path(), "an edit");
        if new != "reuse: false\npaths" {
            assert!(ran(&sample).0.is_empty(), "commit of {file} with {new:?}");
        }
        sample.write(file, &edited(file, old, old));
        commit(sample.dir.path(), "and back");
    }
}

#[test]
fn a_check_that_reads_its_config_as_data_counts_the_actual_text() {
    let sample = project();
    let check = edited(FRONT, "reads: []", &format!("reads: [{FRONT}]"));
    let check = check.replace("cat, web/input", &format!("grep, -q, '^# marker', {FRONT}"));
    sample.write(FRONT, &format!("{check}# marker\n"));
    assert_eq!(ran(&sample).0, ["front.ui", "side.ui"]);
    assert!(ran(&sample).0.is_empty());
    sample.write(FRONT, &check);
    let exit = |args: &[&str]| {
        sample
            .kept_command()
            .args(args)
            .output()
            .unwrap()
            .status
            .code()
    };
    let cached = exit(&["run", "front.ui"]);
    assert_eq!(exit(&["run", "front.ui", "--no-cache"]), Some(1));
    assert_eq!(cached, Some(1));
}

#[test]
fn a_config_file_that_git_ignores_is_named_and_one_for_this_checkout_alone_is_not() {
    let sample = project();
    for (file, text) in [
        (".gitignore", "build\nhidden.yaml\n"),
        (".fastgate/.gitignore", "local/\n"),
        (".fastgate/scripts/build", "true\n"),
        (".fastgate/boundaries/hidden.yaml", "paths: [hidden/**]\n"),
        (".fastgate/local/fastgate.yaml", "checks: { limit: 5m }\n"),
    ] {
        sample.write(file, text);
    }
    let out = sample.kept_command().args(["check", "--json"]).output();
    let (doc, _) = document(&out.expect("fastgate starts"));
    let all = doc["diagnostics"].as_array().expect("a list");
    let hidden = all.iter().filter(|one| one["code"] == "FG2059");
    let said: Vec<String> = hidden.map(ToString::to_string).collect();
    assert_eq!(said.len(), 2, "{doc}");
    for file in [
        ".fastgate/scripts/build",
        ".fastgate/boundaries/hidden.yaml",
    ] {
        assert!(said.iter().any(|text| text.contains(file)), "{file}: {doc}");
    }
}
