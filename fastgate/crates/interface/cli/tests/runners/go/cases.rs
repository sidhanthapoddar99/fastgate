//! Which cases a Go check runs, and what it takes for them to pass.

use super::{GO, config, project, run};
use crate::common::write;
use serde_json::Value;

const PLAIN: &str = "package fixture\nimport \"testing\"\nfunc TestPlain(t *testing.T) {}\n";

fn said(doc: &Value, words: &str) -> bool {
    doc["diagnostics"].to_string().contains(words)
}

/// Each of the two flags would leave the case out by itself.
#[test]
fn goflags_cannot_leave_a_case_out() {
    let sample = project(
        "package fixture\nimport \"testing\"\nfunc TestLeftOut(t *testing.T) { t.Fatal(\"it ran\") }\n",
    );
    let dir = sample.dir.path();
    let flags = "GOFLAGS: '-skip=^TestLeftOut$ -run=^TestNone$'";
    config(&sample, &GO.replace("GOFLAGS: ''", flags));
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    assert!(said(&doc, "has no effect"), "{doc}");
}

#[test]
fn a_go_build_failure_fails_the_check_and_hides_no_other_result() {
    let broken =
        "package fixture\nimport \"testing\"\nfunc TestBroken(t *testing.T) { missing() }\n";
    let sample = project(broken);
    let dir = sample.dir.path();
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "failed", "{doc}");
    assert_eq!(doc["cases"]["selected"], 0, "{doc}");

    write(dir, "other/other_test.go", PLAIN);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "failed", "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    assert!(said(&doc, "undefined: missing"), "{doc}");
}

#[test]
fn a_go_case_that_skips_itself_is_counted_apart_and_never_passes() {
    let skips = "func TestSkipped(t *testing.T) { t.Skip(\"fixture\") }\n";
    let source = format!("package fixture\nimport \"testing\"\n{skips}");
    let alone = project(&source);
    let beside = project(&format!("{source}func TestPassed(t *testing.T) {{}}\n"));
    // The second run is the one that Go answers from its saved result.
    for _ in 0..2 {
        let (doc, exit) = run(&beside, beside.dir.path(), &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], 1, "{doc}");
        assert_eq!(doc["cases"]["skipped"], 1, "{doc}");
        let (doc, exit) = run(&alone, alone.dir.path(), &[], &[]);
        assert_ne!(exit, 0, "a check that only skipped proved nothing: {doc}");
        assert_eq!(doc["cases"]["passed"], 0, "{doc}");
    }
    let name = "example.test/fixture TestSkipped";
    let (doc, exit) = run(&beside, beside.dir.path(), &["--case", name], &[]);
    assert_eq!(
        exit, 3,
        "the one case that was asked for gave no answer: {doc}"
    );
    assert_eq!(doc["cases"]["not_run"], 1, "{doc}");
}

/// A test program whose `TestMain` is `body`.
fn test_main(body: &str) -> String {
    format!(
        r#"package fixture
import ("fmt"; "os"; "testing")
func TestMain(m *testing.M) {{ {body} }}
func TestInner(t *testing.T) {{ fmt.Fprint(os.Stderr) }}
"#
    )
}

#[test]
fn a_package_that_fails_without_a_failed_case_cannot_pass() {
    for body in ["os.Exit(1)", "m.Run(); os.Exit(1)"] {
        let sample = project(&test_main(body));
        let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
        assert_eq!(exit, 3, "{doc}");
        assert!(said(&doc, "failed without a failed case"), "{doc}");
    }
}

#[test]
fn a_case_that_started_and_never_ended_cannot_pass() {
    // The control character is how a test program marks its own lines for Go.
    let body =
        r#"code := m.Run(); fmt.Print("\x16=== RUN   TestGhost\n\x16=== NAME  \n"); os.Exit(code)"#;
    let sample = project(&test_main(body));
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 3, "{doc}");
    assert!(
        said(&doc, "no final result for its case TestGhost"),
        "{doc}"
    );
    assert_eq!(doc["cases"]["not_run"], 1, "{doc}");
}

#[test]
fn a_check_that_ran_no_case_cannot_pass_and_one_silent_package_is_named() {
    let sample = project(&test_main("os.Exit(0)"));
    let dir = sample.dir.path();
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_ne!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "no_tests", "{doc}");

    write(dir, "other/other_test.go", PLAIN);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert!(
        said(&doc, "package example.test/fixture passed and ran no case"),
        "{doc}"
    );
}

#[test]
fn a_filter_that_takes_no_case_says_so() {
    let sample = project(PLAIN);
    for filter in [
        ["--filter", "Absent"],
        ["--filter", "TestPlain/sub"],
        ["--case", "example.test/fixture TestAbsent"],
        ["--case", "example.test/elsewhere TestPlain"],
    ] {
        let (doc, exit) = run(&sample, sample.dir.path(), &filter, &[]);
        assert_eq!(exit, 2, "{filter:?}: {doc}");
        assert!(said(&doc, "matches none of its cases"), "{doc}");
    }
}

#[test]
fn a_go_package_that_runs_its_cases_twice_fails_when_either_run_fails() {
    let source = r#"package fixture
import ("os"; "testing")
var second bool
func TestMain(m *testing.M) { first := m.Run(); second = true; os.Exit(max(first, m.Run())) }
func TestSteady(t *testing.T) {}
func TestSecond(t *testing.T) { if second && BROKEN { t.Fatal("in the second run") } }
"#;
    let sample = project(&source.replace("BROKEN", "false"));
    let dir = sample.dir.path();
    // The second run is the one that Go answers from its saved result.
    for _ in 0..2 {
        let (doc, exit) = run(&sample, dir, &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    }
    write(dir, "fixture_test.go", &source.replace("BROKEN", "true"));
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    assert!(
        doc["failures"].to_string().contains("in the second run"),
        "{doc}"
    );
}

#[test]
fn a_go_run_that_prints_too_much_keeps_the_end_of_its_log() {
    let source = r#"package fixture
import ("fmt"; "strings"; "testing")
func TestLoud(t *testing.T) { for range 6 { fmt.Println(strings.Repeat("loud ", 200_000)) } }
func TestQuiet(t *testing.T) { t.Fatal("the last word") }
"#;
    let sample = project(source);
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 1, "{}", doc["verdict"]);
    let log = std::fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
    let (start, end) = log
        .split_once("[fastgate log truncated]")
        .expect("a cut log");
    assert!(start.contains("loud") && !start.contains("the last word"));
    assert!(end.contains("the last word"));
    assert!(log.len() <= 4 << 20, "{} bytes", log.len());
}

#[test]
fn a_go_failure_names_its_file_with_its_folder() {
    let sample = project(PLAIN);
    let dir = sample.dir.path();
    let test = "package store\nimport \"testing\"\nfunc TestKeep(t *testing.T) { BODY }\n";
    let failures = [
        (
            "store",
            "Keep()",
            "panic: assignment to entry in nil map",
            "store/store.go:5",
        ),
        (
            "other",
            "t.Error(\"no\")",
            "store_test.go:3: no",
            "other/store_test.go:3",
        ),
    ];
    for (folder, body, _, _) in failures {
        let source =
            "package store\n\nvar kept map[string]int\n\nfunc Keep() { kept[\"a\"] = 1 }\n";
        write(dir, &format!("{folder}/store.go"), source);
        let test = test.replace("BODY", body);
        write(dir, &format!("{folder}/store_test.go"), &test);
    }
    let (doc, exit) = run(&sample, dir, &["--no-fail-fast"], &[]);
    assert_eq!(exit, 1, "{doc}");
    for (folder, _, cause, place) in failures {
        let case = format!("example.test/fixture/{folder} TestKeep");
        let rows = doc["failures"].as_array().unwrap();
        let failure = rows.iter().find(|row| row["case"] == case.as_str());
        let failure = failure.unwrap_or_else(|| panic!("{case}: {doc}"));
        let said = failure["cause"][0].as_str().expect("a cause");
        assert!(said.contains(cause), "{doc}");
        assert_eq!(failure["location"], place, "{doc}");
    }
}

#[test]
fn a_go_that_never_starts_its_tests_is_quoted() {
    let sample = project(PLAIN);
    let dir = sample.dir.path();
    write(dir, "go.mod", "module example.test/fixture\n\ngo 1.99\n");
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 3, "{doc}");
    assert!(said(&doc, "go.mod requires go >= 1.99"), "{doc}");
}

#[test]
fn a_go_check_at_its_time_limit_names_the_test_that_ran() {
    let sample = project(
        "package fixture\nimport \"testing\"\nfunc TestQuick(t *testing.T) {}\n\
         func TestHangs(t *testing.T) { select {} }\nfunc init() { go func() { select {} }() }\n",
    );
    let dir = sample.dir.path();
    config(&sample, &format!("{GO}limit: 8s\n"));
    let (doc, exit) = run(&sample, dir, &["--no-fail-fast"], &[]);
    assert_eq!(exit, 3, "{doc}");
    let ran = "ran until the stop: example.test/fixture TestHangs, for ";
    assert!(said(&doc, ran), "{doc}");
}

#[test]
fn a_project_without_a_test_in_go_runs_the_first_one_added() {
    let sample = project("package fixture\n");
    let root = sample.dir.path();
    std::fs::rename(root.join("fixture_test.go"), root.join("fixture.go")).unwrap();
    let (doc, exit) = run(&sample, root, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["untested"], serde_json::json!([]));
    write(
        root,
        "fixture_test.go",
        &PLAIN.replace("{}", "{ t.Fail() }"),
    );
    let (doc, exit) = run(&sample, root, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
}
