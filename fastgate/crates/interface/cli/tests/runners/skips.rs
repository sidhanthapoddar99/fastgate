//! The project's skip list: what a run leaves out, what it says of it, and when a stored pass may
//! answer. The cases here are files, because every machine can run them. Each runner that can
//! leave out one case has its own test beside it.

use super::rust::project;
use crate::common::{Sample, code, commit, conforms, stdout};
use serde_json::{Value, json};
use std::fs;

const CONFIG: &str = "\
paths: ['**']
custom:
  files:
    type: test
    run: [sh, run.sh, '{file}']
    each: ['specs/*.txt']
    reads: []
";
const SCRIPT: &str = "echo \"${1##*/}\" >> .git/ran\ntest \"$(cat \"$1\")\" = pass\n";

fn entry(case: &str, until: &str) -> String {
    format!("- {{ case: '{case}', reason: the sandbox is down, until: {until}, owner: ops }}\n")
}

/// Three cases, of which `specs/b.txt` fails.
fn files(skip: &str) -> Sample {
    let sample = Sample::in_target_dir();
    sample.config(&[("boundaries/app.yaml", CONFIG), ("skip.yaml", skip)]);
    sample.write("run.sh", SCRIPT);
    for (name, text) in [("a", "pass"), ("b", "fail"), ("bb", "pass")] {
        sample.write(&format!("specs/{name}.txt"), text);
    }
    commit(sample.dir.path(), "files");
    sample
}

/// The document of a run, its exit, and the cases that ran.
#[track_caller]
fn run(sample: &Sample, args: &[&str]) -> (Value, i32, Vec<String>) {
    let ran = sample.dir.path().join(".git/ran");
    let _ = fs::remove_file(&ran);
    let args = [
        &["run", "--only", "tests", "--json", "--no-fail-fast"][..],
        args,
    ]
    .concat();
    let out = sample.kept_command().args(&args).output().expect("run");
    let doc: Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|why| panic!("{why}: {}", stdout(&out)));
    conforms(sample, &["run"], &doc);
    let mut ran: Vec<String> = fs::read_to_string(ran)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    ran.sort();
    (doc, code(&out), ran)
}

fn warned<'a>(doc: &'a Value, code: &str) -> Vec<&'a str> {
    let all = doc["diagnostics"].as_array().into_iter().flatten();
    all.filter(|said| said["code"] == code)
        .filter_map(|said| said["cause"].as_str())
        .collect()
}

#[test]
fn a_skipped_case_does_not_run_and_the_run_says_so_fresh_and_reused() {
    let sample = files(&entry("specs/b.txt", "2999-01-01"));
    let expected = json!([{
        "case": "specs/b.txt",
        "reason": "the sandbox is down",
        "until": "2999-01-01",
        "owner": "ops",
    }]);
    let (doc, exit, ran) = run(&sample, &["--cache"]);
    assert_eq!((exit, ran.len()), (0, 2), "{doc:#}");
    assert_eq!(ran, ["a.txt", "bb.txt"], "never by a part of a name");
    assert_eq!(doc["targets"][0]["skip_list"], expected, "{doc:#}");
    assert_eq!(doc["cases"]["skipped"], 1);
    assert_eq!(doc["cases"]["passed"], 2);

    let (doc, exit, ran) = run(&sample, &["--cache"]);
    assert_eq!((exit, ran.len()), (0, 0), "{doc:#}");
    assert!(doc["targets"][0]["reused"].is_object(), "{doc:#}");
    assert_eq!(doc["targets"][0]["skip_list"], expected, "{doc:#}");
    assert_eq!(doc["cases"]["skipped"], 1);

    for args in [
        &["run", "--only", "tests", "--agent"][..],
        &["run", "--only", "tests", "--agent", "--no-cache"],
    ] {
        let out = sample.kept_command().args(args).output().expect("run");
        let said = stdout(&out);
        let line = "skip list: app.files left out `specs/b.txt` until 2999-01-01: \
                    the sandbox is down (ops)";
        assert!(said.lines().any(|found| found == line), "{said}");
        assert!(said.contains("1 skipped"), "{said}");
    }
}

#[test]
fn a_pass_made_with_a_skip_answers_no_run_that_has_the_case() {
    let sample = files(&entry("specs/b.txt", "2999-01-01"));
    run(&sample, &["--cache"]);
    let (doc, ..) = run(&sample, &["--cache"]);
    assert!(doc["targets"][0]["reused"].is_object(), "{doc:#}");
    for list in [entry("specs/b.txt", "2000-01-01"), "[]\n".to_owned()] {
        sample.write(".fastgate/skip.yaml", &list);
        let (doc, exit, ran) = run(&sample, &["--cache"]);
        assert_eq!((exit, ran.len()), (1, 3), "{list}: {doc:#}");
        assert!(doc["targets"][0]["skip_list"].is_null(), "{doc:#}");
    }
}

#[test]
fn an_entry_that_is_over_says_that_its_case_runs_again() {
    let sample = files(&entry("specs/b.txt", "2000-01-01"));
    let (doc, exit, ran) = run(&sample, &[]);
    assert_eq!((exit, ran.len()), (1, 3), "{doc:#}");
    let said = warned(&doc, "FG2042");
    assert_eq!(
        said,
        ["`specs/b.txt` of target `app.files` runs again, because its skip was until 2000-01-01"]
    );
    let out = sample
        .kept_command()
        .args(["run", "--only", "tests", "--agent"])
        .output();
    let said = stdout(&out.expect("run"));
    for part in [
        "warning FG2042  ",
        "  app.files, specs/b.txt\n  `specs/b.txt`",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

#[test]
fn an_entry_without_a_case_warns_and_keeps_no_pass() {
    let list = entry("specs/b.txt", "2999-01-01") + &entry("specs/gone.txt", "2999-01-01");
    let sample = files(&list);
    for _ in 0..2 {
        let (doc, exit, ran) = run(&sample, &["--cache"]);
        assert_eq!((exit, ran.len()), (0, 2), "{doc:#}");
        let said = warned(&doc, "FG6039");
        assert_eq!(said.len(), 1, "{doc:#}");
        assert!(said[0].contains("`specs/gone.txt`"), "{said:?}");
        let entries = doc["targets"][0]["skip_list"].as_array().expect("a list");
        assert_eq!(entries.len(), 1, "{doc:#}");
    }
    // A run of some cases says nothing of the others.
    let (doc, ..) = run(&sample, &["--case", "specs/a.txt"]);
    assert!(warned(&doc, "FG6039").is_empty(), "{doc:#}");
}

#[test]
fn the_case_a_person_names_runs_and_nothing_left_is_no_pass() {
    let sample = files(&entry("specs/b.txt", "2999-01-01"));
    let (doc, exit, ran) = run(&sample, &["--case", "specs/b.txt"]);
    assert_eq!((exit, ran), (1, vec!["b.txt".to_owned()]), "{doc:#}");
    assert!(doc["targets"][0]["skip_list"].is_null(), "{doc:#}");

    let list: String = ["a", "b", "bb"]
        .map(|name| entry(&format!("specs/{name}.txt"), "2999-01-01"))
        .concat();
    sample.write(".fastgate/skip.yaml", &list);
    let (doc, exit, ran) = run(&sample, &[]);
    assert_ne!(exit, 0, "{doc:#}");
    assert!(ran.is_empty(), "{ran:?}");
    assert_eq!(doc["cases"]["skipped"], 3, "{doc:#}");
}

#[test]
fn rust_leaves_out_the_test_by_its_whole_name() {
    let sample = project(
        "mod a {\n    #[test] fn slow() { panic!() }\n    #[test] fn slow_too() {}\n}\n\
         mod b { pub mod a { #[test] fn slow() {} } }\n",
    );
    let skip = entry("fork-fixture a::slow", "2999-01-01");
    sample.write(".fastgate/skip.yaml", &skip);
    let (doc, exit, _) = run(&sample, &[]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc:#}");
    assert_eq!(doc["cases"]["skipped"], 1, "{doc:#}");
    assert_eq!(
        doc["targets"][0]["skip_list"][0]["case"],
        "fork-fixture a::slow"
    );
    let (doc, exit, _) = run(&sample, &["--case", "fork-fixture a::slow"]);
    assert_eq!(exit, 1, "{doc:#}");
}
