//! A command target that writes a JUnit report: fast-gate names the report's path for each run,
//! reads only that file, and takes nothing that is not a whole JUnit document as a report.

use crate::common::{Sample, code, stdout};
use serde_json::Value;
use std::time::Duration;

/// Runs one command target whose shell script is `script`, and returns the run's document.
fn run(s: &Sample, script: &str) -> (Value, i32) {
    let (doc, exit, _) = run_with(s, script, "");
    (doc, exit)
}

fn run_with(s: &Sample, script: &str, keys: &str) -> (Value, i32, Option<Duration>) {
    let path = s.dir.path().join("junit.toml");
    let text = format!(
        "[target.j]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{}\"]\njunit = true\nbudget = \"30s\"\n{keys}",
        script.replace('\\', "\\\\").replace('"', "\\\"")
    );
    std::fs::write(&path, text).expect("write");
    let out = s.run(&["run", "--config", path.to_str().expect("UTF-8"), "--json"]);
    let doc: Value = serde_json::from_slice(&out.stdout).expect("run document");
    let took = doc["targets"][0]["wall_ms"]
        .as_f64()
        .map(|ms| Duration::from_secs_f64(ms / 1_000.0));
    (doc, code(&out), took)
}

fn report(cases: &str) -> String {
    format!(
        "printf '%s' '<testsuites><testsuite name=\"s\">{cases}</testsuite></testsuites>' > \"$FASTGATE_JUNIT\""
    )
}

#[test]
fn an_empty_or_foreign_report_is_exit_3_never_a_pass() {
    let s = Sample::new();
    for write in [
        ": > \"$FASTGATE_JUNIT\"",
        "echo '<html><body>ok</body></html>' > \"$FASTGATE_JUNIT\"",
        "echo '<testsuites>' > \"$FASTGATE_JUNIT\"",
    ] {
        let (doc, exit) = run(&s, write);
        assert_eq!(exit, 3, "{write}: {doc}");
        assert_ne!(doc["targets"][0]["status"], "passed");
    }
}

#[test]
fn a_command_that_writes_no_report_is_exit_3_even_after_a_run_that_did() {
    let s = Sample::new();
    let (doc, exit) = run(
        &s,
        &report("<testcase classname=\"s\" name=\"a\" time=\"0.01\"/>"),
    );
    assert_eq!(exit, 0, "{doc}");
    let (doc, exit) = run(&s, "exit 0");
    assert_eq!(exit, 3, "the last run's report was read: {doc}");
}

#[test]
fn the_report_path_is_fast_gates_own_and_a_project_file_is_never_removed() {
    let s = Sample::new();
    let kept = s.dir.path().join("report.xml");
    std::fs::write(&kept, "mine").expect("write");
    let (doc, exit) = run(
        &s,
        &format!(
            "{}; test -f report.xml",
            report("<testcase classname=\"s\" name=\"a\" time=\"0.01\"/>")
        ),
    );
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(std::fs::read_to_string(&kept).expect("kept"), "mine");
    // The placeholder names the same path as the variable.
    let (doc, exit) = run(
        &s,
        "test \"{junit}\" = \"$FASTGATE_JUNIT\" && : > ok; test -f ok && printf '<testsuite><testcase name=\"b\" time=\"0\"/></testsuite>' > \"{junit}\"",
    );
    assert_eq!(exit, 0, "{doc}");
}

#[test]
fn a_skipped_case_is_counted_as_skipped_not_as_not_run() {
    let s = Sample::new();
    let (doc, exit) = run(
        &s,
        &report(
            "<testcase classname=\"s\" name=\"a\" time=\"0.01\"/><testcase classname=\"s\" name=\"b\"><skipped/></testcase>",
        ),
    );
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["selected"], 1);
    assert_eq!(doc["cases"]["skipped"], 1);
}

#[test]
fn repeated_junit_names_keep_distinct_case_positions_and_histories() {
    let s = Sample::new();
    let first = r#"<testcase classname="file" name="route" time="0.01"/>"#;
    let literal = r#"<testcase classname="file" name="route [#1]" time="0.03"/>"#;
    let pass = r#"<testcase classname="file" name="route" time="0.02"/>"#;
    let fail = r#"<testcase classname="file" name="route" time="0.02"><failure>bad route</failure></testcase>"#;

    let (green, exit) = run(&s, &report(&format!("{first}{pass}{literal}")));
    assert_eq!(exit, 0, "{green}");
    assert_eq!(green["cases"]["selected"], 3, "{green}");
    assert_eq!(green["cases"]["passed"], 3, "{green}");

    let script = format!("{}; exit 1", report(&format!("{literal}{first}{fail}")));
    let (red, exit) = run(&s, &script);
    assert_eq!(exit, 1, "{red}");
    assert_eq!(red["cases"]["selected"], 3, "{red}");
    assert_eq!(red["cases"]["passed"], 2, "{red}");
    assert_eq!(red["cases"]["failed"], 1, "{red}");
    assert_eq!(red["failures"][0]["case"], "file route [#2]");

    let config = s.dir.path().join("junit.toml");
    let (history, out) = s.json(&["times", "j", "--config", config.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 0, "{history}");
    let cases = history["cases"].as_array().expect("case histories");
    assert_eq!(cases.len(), 3, "{history}");
    for (id, passes, status) in [
        ("file route [#1]#", 2, "passed"),
        ("file route [#2]", 1, "failed"),
        ("file route [#1]", 2, "passed"),
    ] {
        assert!(
            cases.iter().any(|case| {
                case["case_id"] == id && case["runs"] == passes && case["last_status"] == status
            }),
            "{id}: {history}"
        );
    }
}

#[test]
fn a_passing_case_with_no_time_cannot_be_judged_against_its_budget() {
    let s = Sample::new();
    let (doc, exit) = run(&s, &report("<testcase classname=\"s\" name=\"a\"/>"));
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["cases"]["unjudged"], 1);
}

#[test]
fn a_report_case_can_never_be_taken_for_the_whole_command() {
    let s = Sample::new();
    // The report passes its one case, but the command failed: the target fails or is not run.
    let (doc, exit) = run(
        &s,
        &format!("{}; exit 1", report("<testcase name=\"j\" time=\"0.01\"/>")),
    );
    assert_eq!(
        exit, 3,
        "a passing report with a failing exit is a runner fault, not a test failure: {doc}"
    );
    assert_eq!(doc["cases"]["failed"], 0, "no case was invented: {doc}");
}

#[test]
fn a_command_stopped_at_its_timeout_is_never_green_whatever_its_report_says() {
    let s = Sample::new();
    let script = format!(
        "{}; sleep 30",
        report("<testcase name=\"a\" time=\"0.01\"/>")
    );
    let (doc, exit, took) = run_with(&s, &script, "timeout = \"500ms\"\n");
    assert_eq!(exit, 3, "{doc}");
    assert_ne!(doc["targets"][0]["status"], "passed");
    assert!(
        took.expect("the admitted target reported its wall time") < Duration::from_secs(20),
        "the timeout did not stop it"
    );
}

#[test]
fn a_report_that_contradicts_itself_beside_a_passing_case_is_exit_3() {
    let s = Sample::new();
    for cases in [
        "<testcase name=\"ok\" time=\"0.01\"/><testcase name=\"bad\" time=\"0.01\"><failure>no</failure><skipped/></testcase>",
        "<testcase name=\"ok\" time=\"0.01\"/><testcase name=\"outer\" time=\"0.01\"><failure>no</failure><testcase name=\"inner\" time=\"0.01\"></testcase></testcase>",
    ] {
        let (doc, exit) = run(&s, &report(cases));
        assert_eq!(exit, 3, "{cases}: {doc}");
    }
}

#[test]
fn a_whole_command_and_a_reported_case_of_its_name_keep_separate_histories() {
    let s = Sample::new();
    let whole = s.dir.path().join("whole.toml");
    std::fs::write(
        &whole,
        "[target.j]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .expect("write");
    let whole = whole.to_str().expect("UTF-8");
    let (doc, out) = s.json(&["run", "--config", whole]);
    assert_eq!(code(&out), 0, "{doc}");
    let (doc, exit) = run(&s, &report("<testcase name=\"j\" time=\"0.01\"/>"));
    assert_eq!(exit, 0, "{doc}");
    let (times, out) = s.json(&["times", "j", "--config", whole]);
    assert_eq!(code(&out), 0, "{times}");
    let cases = times["cases"].as_array().expect("cases");
    assert_eq!(cases.len(), 2, "two histories, not one: {times}");
    assert!(cases.iter().all(|c| c["runs"] == 1), "{times}");
}

#[test]
fn a_report_with_a_failure_from_a_command_killed_by_a_signal_is_exit_3() {
    let s = Sample::new();
    let script = format!(
        "{}; kill -KILL $$",
        report("<testcase name=\"a\" time=\"0.01\"><failure>no</failure></testcase>")
    );
    let (doc, exit) = run(&s, &script);
    assert_eq!(exit, 3, "the crash is not explained by the failure: {doc}");
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
    assert_eq!(
        doc["failures"][0]["status"], "failed",
        "the failure stands: {doc}"
    );
}

#[test]
fn a_failure_told_only_in_the_report_is_in_the_log_the_output_names() {
    let s = Sample::new();
    // The detail is joined only when the script runs, so the command line the log shows does
    // not hold it.
    let script = "a=the-deep; b=-detail; printf '<testsuite><testcase name=\"a\" time=\"0.01\"><failure>%s%s</failure></testcase></testsuite>' \"$a\" \"$b\" > \"$FASTGATE_JUNIT\"; exit 1";
    let (doc, exit) = run(&s, script);
    assert_eq!(exit, 1, "{doc}");
    let log = doc["failures"][0]["log"].as_str().expect("a log");
    let text = std::fs::read_to_string(log).expect("the log");
    assert!(text.contains("the-deep-detail"), "{text}");
}

#[test]
fn a_second_name_for_a_report_left_by_earlier_work_is_refused() {
    let s = Sample::new();
    let old = s.dir.path().join("old.xml");
    std::fs::write(
        &old,
        "<testsuites tests=\"1\"><testsuite name=\"s\"><testcase name=\"a\" time=\"0.01\"/></testsuite></testsuites>",
    )
    .expect("write");
    let old = old.to_str().expect("UTF-8");
    let script = format!("ln '{old}' \"$FASTGATE_JUNIT\"");
    let (doc, exit) = run(&s, &script);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
}

#[test]
fn a_suite_that_counts_a_failure_none_of_its_cases_show_is_exit_3() {
    let s = Sample::new();
    let script = "printf '%s' '<testsuites><testsuite name=\"s\" tests=\"2\" failures=\"1\"><testcase name=\"a\" time=\"0.01\"/><testcase name=\"b\" time=\"0.01\"/></testsuite></testsuites>' > \"$FASTGATE_JUNIT\"";
    let (doc, exit) = run(&s, script);
    assert_eq!(exit, 3, "the lost failure is never a pass: {doc}");
}

#[test]
fn the_failures_shown_keep_to_the_line_limit_with_their_notice() {
    let s = Sample::new();
    let cases: String = (0..4)
        .map(|i| format!("<testcase name=\"c{i}\"><failure message=\"boom {i}\"/></testcase>"))
        .collect();
    let path = s.dir.path().join("many.toml");
    let script = format!("{}; exit 1", report(&cases));
    std::fs::write(
        &path,
        format!(
            "[target.j]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{}\"]\njunit = true\n",
            script.replace('\\', "\\\\").replace('"', "\\\"")
        ),
    )
    .expect("write");
    let out = s.run_env(
        &[
            "run",
            "--config",
            path.to_str().expect("UTF-8"),
            "--max-output",
            "4",
        ],
        &[],
    );
    let text = stdout(&out);
    assert_eq!(code(&out), 1, "{text}");
    assert!(text.contains("not run in j: 0 selected case(s)"), "{text}");
    let failures: Vec<&str> = text
        .lines()
        .skip_while(|l| !l.starts_with("FAIL "))
        .take_while(|l| !l.starts_with("not run in "))
        .collect();
    assert!(failures.len() <= 4, "{text}");
    assert!(
        failures.last().is_some_and(|l| l.contains("not shown")),
        "{text}"
    );
    assert!(
        !text.contains("more in the logs"),
        "one notice only: {text}"
    );
}

#[test]
fn a_report_in_this_producers_folder_survives_a_backward_clock_step() {
    let s = Sample::new();
    let body = report(r#"<testcase name="a" time="0.01"/>"#);
    let script = format!("{body}; touch -t 200001010000 \"$FASTGATE_JUNIT\"");
    let (doc, exit) = run(&s, &script);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1);
}

#[test]
fn each_distinct_report_assertion_message_reaches_the_failure_log() {
    let s = Sample::new();
    let body = report(
        r#"<testcase name="a" time="0.01"><failure message="first detail"/><failure message="second detail"/></testcase>"#,
    );
    let (doc, exit) = run(&s, &format!("{body}; exit 1"));
    assert_eq!(exit, 1, "{doc}");
    let log = doc["failures"][0]["log"].as_str().expect("log path");
    let text = std::fs::read_to_string(log).expect("log");
    assert!(text.contains("first detail"));
    assert!(text.contains("second detail"));
}

#[test]
fn an_undeclared_entity_cannot_supply_a_passing_case_name() {
    let sample = Sample::new();
    let script = report(r#"<testcase name="x&bogus;" time="0.1"/>"#);
    let (doc, code) = run(&sample, &script);
    assert_eq!(code, 3, "{doc}");
    assert_eq!(doc["cases"]["passed"], 0, "{doc}");
    assert!(doc.to_string().contains("FG6021"), "{doc}");
}
