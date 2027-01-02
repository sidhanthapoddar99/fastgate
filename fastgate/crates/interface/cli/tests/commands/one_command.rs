//! `fastgate run` checks every kind, each flag narrows it, and a narrowed run says what it left
//! out. The commands that went into it check nothing and name the new call.

use crate::common::busy::{piped, until_output};
use crate::common::{
    LIGHT_JOBS, Sample, assert_json_exit, code, commit, conforms, guard_off, stderr, stdout,
};
use fastgate_store::checkout_lock::{self, Use};
use serde_json::{Value, json};

const WORDS: [&str; 4] = ["lint", "types", "tests", "checks"];
const NAMES: [&str; 4] = ["api.style", "api.shape", "api.unit", "api.layout"];

/// The boundary `api` with a check of each kind, each of which passes as long as a file of its name
/// says so, one more check that runs only when asked, and the boundary `web` with a test.
fn project() -> Sample {
    let check = |name: &str, kind: &str| {
        format!("  {name}: {{ type: {kind}, run: [grep, -q, good, api/{name}], reads: [] }}\n")
    };
    let of_each_kind = [
        check("layout", "check"),
        check("unit", "test"),
        check("shape", "typecheck"),
        check("style", "lint"),
    ];
    let slow = "  slow: { type: test, run: ['true'], reads: [], when: asked }\n";
    let api = format!("paths: [api/**]\ncustom:\n{}{slow}", of_each_kind.concat());
    let web = "paths: [web/**]\ncustom:\n  unit: { type: test, run: ['true'], reads: [] }\n";
    let sample =
        Sample::with_config(&[("boundaries/api.yaml", &api), ("boundaries/web.yaml", web)]);
    sample.write("web/a.txt", "one\n");
    for name in ["style", "shape", "unit", "layout"] {
        sample.write(&format!("api/{name}"), "good\n");
    }
    commit(sample.dir.path(), "one check of each kind");
    sample
}

/// The report of `fastgate run` with `args`, which must exit with `exit`, and the last line of the
/// same run as text.
#[track_caller]
fn run(sample: &Sample, args: &[&str], exit: i32) -> (Value, String) {
    let words = [&["run"], args].concat();
    let (doc, out) = sample.json_env(&words, &[LIGHT_JOBS]);
    assert_eq!(code(&out), exit, "{words:?}: {doc:#}");
    conforms(sample, &["run"], &doc);
    let text = sample.run_env(&words, &[LIGHT_JOBS]);
    assert_eq!(code(&text), exit, "{words:?}: {}", stdout(&text));
    let last = stdout(&text).lines().last().unwrap_or_default().to_owned();
    (doc, last)
}

fn names<'d>(doc: &'d Value, rows: &str) -> Vec<&'d str> {
    let rows = doc[rows].as_array().into_iter().flatten();
    rows.filter_map(|row| row["name"].as_str()).collect()
}

/// Two agents can work in one checkout. The second run takes the files as the first one left them.
#[test]
fn a_run_of_every_kind_waits_for_the_other_run_in_its_checkout() {
    if guard_off() {
        return;
    }
    let sample = project();
    let git = sample.dir.path().join(".git");
    let first = checkout_lock::take(&git, Use::Shared, || ()).expect("the checkout");
    let mut second = piped(sample.command().args(["run", "--json"]));
    let mut said = second.stderr.take().unwrap();
    until_output(&mut second, &mut said, "the wait", |said| {
        String::from_utf8_lossy(said).contains("another run uses this checkout")
    });
    sample.write("api/style", "bad\n");
    drop(first);
    let doc = assert_json_exit(&second.wait_with_output().unwrap(), 1);
    assert_eq!(doc["failures"][0]["target"], "api.style", "{doc:#}");
}

#[test]
fn a_run_without_a_word_checks_every_kind_in_order_and_is_not_narrowed() {
    let sample = project();
    let (doc, last) = run(&sample, &[], 0);
    assert_eq!(names(&doc, "kinds"), WORDS, "{doc:#}");
    let ran = names(&doc, "targets");
    assert_eq!(
        ran,
        [
            "api.style",
            "api.shape",
            "api.unit",
            "web.unit",
            "api.layout"
        ]
    );
    assert!(doc.get("narrowed").is_none_or(Value::is_null), "{doc:#}");
    assert!(!last.starts_with("not checked: "), "{last}");
    assert!(
        doc["only_when_asked"].to_string().contains("api.slow"),
        "{doc:#}"
    );

    let (doc, _) = run(&sample, &["--all"], 0);
    assert!(names(&doc, "targets").contains(&"api.slow"), "{doc:#}");
}

#[test]
fn each_word_of_only_takes_its_kind_and_the_run_says_what_it_left_out() {
    let sample = project();
    for (at, word) in WORDS.into_iter().enumerate() {
        let (doc, last) = run(&sample, &["--only", word], 0);
        assert_eq!(names(&doc, "kinds"), [word], "{doc:#}");
        assert!(names(&doc, "targets").contains(&NAMES[at]), "{doc:#}");
        let of_it = doc["targets"].as_array().unwrap().iter();
        assert!(of_it.clone().all(|row| row["kind"] == word), "{doc:#}");

        let narrowed = &doc["narrowed"];
        let others: Vec<_> = WORDS.into_iter().filter(|other| *other != word).collect();
        assert_eq!(narrowed["by"], json!(["only"]), "{doc:#}");
        assert_eq!(narrowed["kinds"], json!(others), "{doc:#}");
        assert_eq!(narrowed["line"], last, "{doc:#}");
        for other in others {
            assert!(
                last.starts_with("not checked: ") && last.contains(other),
                "{last}"
            );
        }
    }
    let (doc, _) = run(&sample, &["--only", "checks,lint"], 0);
    assert_eq!(names(&doc, "kinds"), ["lint", "checks"], "{doc:#}");
    // All four words leave nothing out.
    let (doc, _) = run(&sample, &["--only", &WORDS.join(",")], 0);
    assert!(doc.get("narrowed").is_none_or(Value::is_null), "{doc:#}");

    let (doc, out) = sample.json(&["run", "--only", "tets"]);
    assert_eq!(code(&out), 2, "{doc}");
    for word in WORDS {
        assert!(
            doc["diagnostics"][0].to_string().contains(word),
            "{word}: {doc}"
        );
    }
}

#[test]
fn a_name_takes_one_check_of_any_kind_and_a_boundary_takes_all_of_its_checks() {
    let sample = project();
    for name in NAMES {
        let (doc, last) = run(&sample, &[name], 0);
        assert_eq!(names(&doc, "targets"), [name], "{doc:#}");
        assert_eq!(doc["narrowed"]["by"], json!(["names"]), "{doc:#}");
        assert_eq!(last, format!("not checked: every check but {name}"));
    }
    let (doc, last) = run(&sample, &["api"], 0);
    assert_eq!(names(&doc, "targets"), NAMES, "{doc:#}");
    assert_eq!(last, "not checked: every check but those of api");
    let (doc, _) = run(&sample, &["api", "--only", "lint,tests"], 0);
    assert_eq!(names(&doc, "targets"), ["api.style", "api.unit"], "{doc:#}");
    let (doc, _) = run(&sample, &["api.slow"], 0);
    assert_eq!(names(&doc, "targets"), ["api.slow"], "{doc:#}");
}

/// A filter selects tests, so nothing but tests can run beside one.
#[test]
fn a_filter_takes_the_tests_alone() {
    let sample = project();
    let (doc, last) = run(&sample, &["api", "--filter", "unit"], 0);
    assert_eq!(names(&doc, "kinds"), ["tests"], "{doc:#}");
    assert_eq!(names(&doc, "targets"), ["api.unit"], "{doc:#}");
    let by = doc["narrowed"]["by"].as_array().unwrap();
    assert!(by.contains(&json!("filter")), "{doc:#}");
    assert!(last.contains("the cases outside `--filter`"), "{last}");
    let (doc, out) = sample.json(&["run", "--only", "lint", "--filter", "unit"]);
    assert_eq!(code(&out), 2, "{doc}");
}

#[test]
fn a_delta_takes_what_the_changes_reach_and_counts_the_rest() {
    let sample = project();
    let (doc, last) = run(&sample, &["--delta", "HEAD"], 0);
    assert_eq!(names(&doc, "targets"), [""; 0], "{doc:#}");
    assert!(last.starts_with("not checked: "), "{last}");

    sample.write("web/a.txt", "two\n");
    let (doc, last) = run(&sample, &["--delta", "HEAD"], 0);
    assert_eq!(names(&doc, "targets"), ["web.unit"], "{doc:#}");
    let narrowed = &doc["narrowed"];
    assert_eq!(narrowed["by"], json!(["delta"]), "{doc:#}");
    assert_eq!(
        narrowed["unreached"],
        json!({"checks": 4, "of": 5}),
        "{doc:#}"
    );
    let told = "not checked: 4 of 5 checks, which the changes since HEAD do not reach";
    assert_eq!(last, told);
    // The older name of the flag.
    let (doc, _) = run(&sample, &["--changed", "HEAD"], 0);
    assert_eq!(names(&doc, "targets"), ["web.unit"], "{doc:#}");
}

#[test]
fn a_red_lint_leaves_the_tests_out_unless_the_run_goes_on_after_a_failure() {
    let sample = project();
    sample.write("api/style", "bad\n");
    let statuses = |doc: &Value| -> Vec<String> {
        let kinds = doc["kinds"].as_array().unwrap().iter();
        let status = kinds.map(|kind| kind["status"].as_str().unwrap().to_owned());
        status.collect()
    };
    let (doc, _) = run(&sample, &[], 1);
    assert_eq!(statuses(&doc), ["failed", "not_run", "not_run", "not_run"]);
    assert_eq!(names(&doc, "targets"), ["api.style"], "{doc:#}");
    let (doc, _) = run(&sample, &["--no-fail-fast"], 1);
    assert_eq!(statuses(&doc), ["failed", "passed", "passed", "passed"]);
    assert_eq!(names(&doc, "targets").len(), 5, "{doc:#}");
    let setting = ["--set", "checks.fail-fast=false"];
    let (doc, _) = run(&sample, &setting, 1);
    assert_eq!(statuses(&doc), ["failed", "passed", "passed", "passed"]);
}

/// Nothing of the machinery that caps the writes holds a run of several kinds.
#[test]
fn a_write_cap_is_refused_where_it_could_not_hold() {
    let sample = project();
    let (doc, out) = sample.json(&["run", "--write-cap", "1000000000"]);
    assert_eq!(code(&out), 2, "{doc}");
    assert!(
        doc["diagnostics"][0].to_string().contains("--write-cap"),
        "{doc}"
    );
}

/// The lint alone and the types alone work in the grant of the fastgate command around them. A run
/// of several kinds wants the checkout for itself, so it says so instead of waiting for its parent.
#[test]
fn inside_another_run_one_kind_works_and_several_are_refused() {
    if guard_off() {
        return;
    }
    let sample = project();
    let kept = tempfile::tempdir().unwrap();
    let report = kept.path().join("report");
    let inside = |args: &str| -> Value {
        let script = format!("timeout 60 \"$0\" run --json {args} > \"$1\" || true");
        let out = sample
            .kept_command()
            .args(["queue", "exec", "--threads", "2", "--memory", "1GiB", "--"])
            .args(["sh", "-c", &script, env!("CARGO_BIN_EXE_fastgate")])
            .arg(&report)
            .output()
            .unwrap();
        assert_eq!(code(&out), 0, "{args}: {}", stderr(&out));
        serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap()
    };
    for (word, name) in [("lint", "api.style"), ("types", "api.shape")] {
        let doc = inside(&format!("--only {word}"));
        assert_eq!(doc["exit_code"], 0, "{doc:#}");
        conforms(&sample, &["run"], &doc);
        assert_eq!(names(&doc, "kinds"), [word], "{doc:#}");
        assert_eq!(names(&doc, "targets"), [name], "{doc:#}");
    }
    let refused = || {
        let doc = inside("--only lint,types");
        assert_eq!(doc["exit_code"], 3, "{doc:#}");
        let said = doc["diagnostics"][0].to_string();
        assert!(said.contains("inside another run of fastgate"), "{said}");
    };
    refused();
    // The run around it can use the checkout, and a wait for that one would never end.
    let git = sample.dir.path().join(".git");
    let _around = checkout_lock::take(&git, Use::Shared, || ()).expect("the checkout");
    refused();
}

/// A CI file that still has an old command must go red, and its error must say what to type.
#[test]
fn an_old_command_checks_nothing_and_names_the_new_call() {
    let sample = project();
    for (old, new) in [
        (&["gate"][..], "fastgate run --delta HEAD"),
        (&["gate", "--delta", "main"], "fastgate run --delta main"),
        (&["gate", "--all"], "fastgate run"),
        (
            &["gate", "--test-target", "api.unit"],
            "fastgate run api.unit",
        ),
        (&["gate", "--test-all"], "fastgate run --only tests"),
        (&["lint", "api.style"], "fastgate run api.style"),
        (
            &["lint", "--changed", "main"],
            "fastgate run --only lint --delta main",
        ),
        (&["typecheck"], "fastgate run --only types --delta HEAD"),
    ] {
        let (doc, out) = sample.json(old);
        assert_eq!(code(&out), 2, "{old:?}: {doc}");
        conforms(&sample, &["run"], &doc);
        let said = &doc["diagnostics"][0];
        assert_eq!(said["code"], "FG1039", "{old:?}: {doc}");
        assert_eq!(
            said["next"].as_str(),
            Some(&*format!("{new} --json")),
            "{doc}"
        );

        let out = sample.run(old);
        assert_eq!(code(&out), 2, "{old:?}");
        let told = format!("{}{}", stdout(&out), stderr(&out));
        assert!(
            told.lines()
                .any(|line| line.trim() == format!("hint: run {new}")),
            "{told}"
        );
    }
    let (doc, _) = sample.json(&["last"]);
    assert!(doc["last"].is_null(), "an old command keeps no run: {doc}");

    let help = stdout(&sample.run(&["--help"]));
    for old in ["gate", "lint", "typecheck"] {
        let listed = |line: &str| line.split_whitespace().next() == Some(old);
        assert!(!help.lines().any(listed), "{old}: {help}");
        let why = stdout(&sample.run(&["explain", "FG1039"]));
        assert!(why.contains(&format!("fastgate {old}")), "{why}");
    }
}

#[test]
fn tests_only_keeps_other_readers_out_of_the_plan_and_run() {
    let sample = project();
    let config = "paths: [api/**]\ncustom:\n";
    let readers: String = ["test", "lint", "typecheck", "check"]
        .map(|kind| format!("  read-{kind}: {{ type: {kind}, run: ['true'], reads: [shared] }}\n"))
        .concat();
    sample.write(
        ".fastgate/boundaries/api.yaml",
        &format!("{config}{readers}"),
    );
    sample.write("shared", "one\n");
    commit(sample.dir.path(), "one reader of each kind");
    sample.write("shared", "two\n");
    for (extra, count) in [(&[][..], 4), (&["--only", "tests"], 1)] {
        let args = [&["plan", "--delta", "HEAD"][..], extra].concat();
        let (doc, out) = sample.json(&args);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(
            doc["paths"][0]["readers"].as_array().unwrap().len(),
            count,
            "{doc}"
        );
    }
    let (doc, out) = sample.json(&["run", "api", "--only", "tests"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(names(&doc, "targets"), ["api.read-test"]);
}
