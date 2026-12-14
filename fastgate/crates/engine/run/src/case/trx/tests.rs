use super::{TestRun, parse, time};
use crate::case::Reported;
use std::time::Duration;

const PASSED: &str = r#"<UnitTestResult testId="1" testName="N.C.Adds" duration="00:00:00.0120000" outcome="Passed"/>"#;
const DEFINED: &str = r#"<UnitTest id="1"><TestMethod codeBase="/a/bin/Debug/net8.0/A.dll" className="N.C" name="Adds"/></UnitTest>"#;

/// A report as the tools write it: the results first, then where each test is.
fn report(results: &str, definitions: &str, summary: &str) -> Result<TestRun, String> {
    parse(&format!(
        "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<TestRun id=\"x\" \
         xmlns=\"http://microsoft.com/schemas/VisualStudio/TeamTest/2010\"><Results>{results}\
         </Results><TestDefinitions>{definitions}</TestDefinitions><ResultSummary \
         outcome=\"Completed\">{summary}</ResultSummary></TestRun>"
    ))
}

/// One result with this outcome and these elements inside.
fn one(outcome: &str, inside: &str) -> super::Test {
    let result = format!(
        r#"<UnitTestResult testId="1" testName="N.C.Adds" outcome="{outcome}">{inside}</UnitTestResult>"#
    );
    let mut run = report(&result, DEFINED, r#"<Counters total="1"/>"#).unwrap();
    run.tests.remove(0)
}

#[test]
fn a_result_gets_the_place_that_the_report_gives_further_down() {
    let run = report(PASSED, DEFINED, r#"<Counters total="1" passed="1"/>"#).unwrap();
    let test = &run.tests[0];
    assert_eq!(test.module, "/a/bin/Debug/net8.0/A.dll");
    assert_eq!(test.class, "N.C");
    assert_eq!(test.result.id.0, "N.C.Adds");
    assert_eq!(test.result.reported, Reported::Passed);
    assert_eq!(test.result.duration, Some(Duration::from_millis(12)));
    assert_eq!(test.result.retries, Some(0));
    assert!(run.errors.is_empty());
}

#[test]
fn only_three_outcomes_are_no_failure() {
    let said = |outcome| one(outcome, "").result.reported;
    assert_eq!(said("Passed"), Reported::Passed);
    assert_eq!(said("NotExecuted"), Reported::Skipped);
    assert_eq!(said("Timeout"), Reported::TimedOut);
    for other in ["Failed", "Error", "Aborted", "Inconclusive", "passed", ""] {
        assert_eq!(said(other), Reported::Failed, "{other}");
    }
    let aborted = one("Aborted", "").result.message;
    assert_eq!(aborted.as_deref(), Some("its outcome is `Aborted`"));
}

#[test]
fn a_failure_keeps_its_words() {
    let inside = "<Output><StdOut>1 &lt; 2</StdOut><ErrorInfo><Message>broke &amp; fell\nexpected \
                  1</Message><StackTrace>   at N.C.Adds()</StackTrace></ErrorInfo></Output>";
    let failed = one("Failed", inside).result;
    assert_eq!(failed.message.as_deref(), Some("broke & fell"));
    assert_eq!(failed.output, "1 < 2\nexpected 1\n   at N.C.Adds()");
    let passed = one("Passed", inside).result;
    assert_eq!((passed.message, passed.output.as_str()), (None, ""));
}

#[test]
fn the_rows_inside_a_result_are_counted_and_not_taken() {
    let rows = r#"<InnerResults><UnitTestResult testId="1" testName="row" outcome="Failed"><Output><ErrorInfo><Message>inner</Message></ErrorInfo></Output></UnitTestResult></InnerResults>"#;
    let outer = format!(
        r#"<UnitTestResult testId="1" testName="N.C.Adds" outcome="Failed">{rows}</UnitTestResult>"#
    );
    let run = report(&outer, DEFINED, r#"<Counters total="2"/>"#).unwrap();
    assert_eq!(run.tests.len(), 1);
    assert_eq!(run.tests[0].result.message, None);
}

#[test]
fn a_class_loses_the_assembly_after_it() {
    let named = |class: &str| {
        let defined = DEFINED.replace("N.C\"", &format!("{class}\""));
        let mut run = report(PASSED, &defined, "").unwrap();
        run.tests.remove(0).class
    };
    assert_eq!(named("N.C, A, Version=1.0.0.0"), "N.C");
    assert_eq!(named("N.C`1[[A, B],[C, D]], A"), "N.C`1[[A, B],[C, D]]");
}

#[test]
fn errors_of_the_run_are_kept_apart() {
    let infos = r#"<RunInfos><RunInfo outcome="Error"><Text>Test host process crashed</Text></RunInfo><RunInfo outcome="Warning"><Text>slow</Text></RunInfo></RunInfos>"#;
    let summary = format!(r#"<Counters total="0"/><Output><StdOut>x</StdOut></Output>{infos}"#);
    let run = report("", "", &summary).unwrap();
    assert!(run.tests.is_empty());
    assert_eq!(run.errors, ["Test host process crashed"]);
}

#[test]
fn a_report_that_is_no_evidence_is_an_error() {
    let whole = format!(
        "<TestRun><Results>{PASSED}</Results><TestDefinitions>{DEFINED}</TestDefinitions></TestRun>"
    );
    assert!(parse(&whole).is_ok());
    let cut = &whole[..whole.len() - "</TestRun>".len()];
    for (xml, why) in [
        ("", "cut off"),
        (cut, "cut off"),
        ("<html></html>", "`<html>` is no TRX report"),
        ("<TestRun/><TestRun/>", "is no TRX report"),
        (
            &whole.replace("id=\"1\"", "id=\"2\""),
            "does not say where the test `N.C.Adds` is",
        ),
        (
            &whole.replace("00:00:00.0120000", "soon"),
            "`soon` is not a duration",
        ),
        (&whole.replace(" testId=\"1\"", ""), "has no `testId`"),
        (
            &whole.replace("testName=\"N.C.Adds\"", ""),
            "has no test name",
        ),
    ] {
        let said = parse(xml).unwrap_err();
        assert!(said.contains(why), "{said}");
    }
    let fewer = report(PASSED, DEFINED, r#"<Counters total="2"/>"#).unwrap_err();
    assert_eq!(fewer, "it counts 2 results and holds 1");
}

#[test]
fn a_time_span_may_count_days() {
    assert_eq!(time("1.02:03:04.5"), Ok(Duration::from_millis(93_784_500)));
    assert_eq!(time("00:00:00"), Ok(Duration::ZERO));
    assert!(time("00:01").is_err());
    assert!(time("00:00:-1").is_err());
}
