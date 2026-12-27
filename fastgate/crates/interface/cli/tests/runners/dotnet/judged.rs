//! What the reports and the exit of one run add up to.

use super::*;

#[test]
fn a_failed_test_is_red_with_its_words() {
    let project = Project::new("");
    project.reports(
        "one",
        A,
        &[
            ("Adds", "Passed"),
            ("Breaks", "Failed"),
            ("Hangs", "Timeout"),
        ],
    );
    project.ends(1, "");
    let (doc, exit) = project.run(&[]);
    let unjudged = crate::common::assert_timeout(&doc, exit, "A N.C.Hangs");
    assert_eq!(counts(&doc), [1, 2 - u64::from(unjudged), 0], "{doc:#}");
    assert!(
        doc["failures"].as_array().unwrap().iter().any(|row| {
            row["case"] == "A N.C.Breaks" && row["status"] == "failed" && row["why"] == "failed"
        }),
        "{doc:#}"
    );
    assert!(
        doc["failures"].to_string().contains("Breaks broke"),
        "{doc:#}"
    );
    assert!(
        doc["failures"].to_string().contains("A N.C.Breaks"),
        "{doc:#}"
    );
}

#[test]
fn an_exit_and_a_report_that_disagree_are_a_fault() {
    for (exit, outcome, why) in [
        (0, "Failed", "reported a failed case"),
        (1, "Passed", "reported no failed case"),
    ] {
        let project = Project::new("");
        project.reports("one", A, &[("Adds", outcome)]);
        project.ends(exit, "");
        let (doc, ended) = project.run(&[]);
        assert_eq!(ended, 3, "{doc:#}");
        says(&doc, why);
    }
}

#[test]
fn an_empty_run_requires_a_whole_report() {
    let project = Project::new("");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "no test project wrote a report");

    project.tool("one.trx", "<TestRun><Results>");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "the report one.trx");

    project.reports("one", A, &[("Adds", "Passed")]);
    project.ends(0, "Results File: /x/one.trx\nResults File: /x/one.trx\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "2 test modules wrote a report, and 1 are left");

    project.reports("one", A, &[]);
    project.ends(0, "");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["targets"][0]["untested"], serde_json::json!([]));
}

#[test]
fn a_module_that_crashed_is_a_fault_with_its_reason() {
    let project = Project::new("");
    project.reports("one", A, &[("Adds", "Passed")]);
    project.crashes("two");
    project.ends(1, "");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(
        &doc,
        "a test module did not end well: Test host process crashed",
    );
}

#[test]
fn a_build_error_is_told_with_its_place() {
    let project = Project::new("");
    let root = project.sample.dir.path().canonicalize().unwrap();
    let line = format!(
        "{0}/A/T.cs(1,28): error CS0117: no Y [{0}/A/A.csproj]\n",
        root.display()
    );
    project.ends(1, &line.repeat(2));
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    says(&doc, "the build failed: error CS0117: no Y");
    says(&doc, "A/T.cs");
    // The tests of the other projects ran all the same.
    project.reports("one", A, &[("Adds", "Passed")]);
    let (doc, exit) = project.run(&[]);
    assert_eq!((exit, counts(&doc)), (1, [1, 0, 0]), "{doc:#}");
    says(&doc, "the build failed: error CS0117: no Y");
}

#[test]
fn a_case_is_judged_alone_though_the_whole_suite_runs() {
    let project = Project::new("");
    project.reports(
        "one",
        A,
        &[
            ("Adds", "Passed"),
            ("Breaks", "Failed"),
            ("Later", "NotExecuted"),
        ],
    );
    project.ends(1, "");
    let (doc, exit) = project.run(&["--case", "A N.C.Adds"]);
    assert_eq!((exit, counts(&doc)), (0, [1, 0, 0]), "{doc:#}");
    let (doc, exit) = project.run(&["--filter", "Breaks"]);
    assert_eq!((exit, counts(&doc)), (1, [0, 1, 0]), "{doc:#}");
    let (doc, exit) = project.run(&["--case", "A N.C.Later"]);
    assert_ne!(exit, 0, "a skipped test proves nothing: {doc:#}");
    let (doc, exit) = project.run(&["--filter", "Nothing"]);
    assert_ne!(exit, 0, "{doc:#}");
    says(&doc, "matches none of its");
}
