use super::*;
use std::path::Path;

fn listed(names: &[&str]) -> Tests {
    let test = |name: &&str| serde_json::json!({"name": name, "command": ["/b/t"]});
    let tests: Vec<_> = names.iter().map(test).collect();
    let list = serde_json::json!({"kind": "ctestInfo", "tests": tests});
    Tests::read(&list.to_string(), Path::new("/b")).expect("a list")
}

fn report(cases: &[(&str, &str, &str)]) -> String {
    let case = |(name, status, inner): &(&str, &str, &str)| {
        format!(
            "<testcase name=\"{name}\" classname=\"{name}\" time=\"0.25\" status=\"{status}\">
{inner}<properties/><system-out>a &lt; b &amp; c</system-out></testcase>\n"
        )
    };
    let cases_text: String = cases.iter().map(case).collect();
    let count = cases.len();
    format!(
        "<?xml version=\"1.0\"?>\n<testsuite name=\"x\" tests=\"{count}\">\n{cases_text}</testsuite>\n"
    )
}

#[test]
fn every_way_a_test_ends_has_its_own_result() {
    for (status, inner, expected) in [
        ("run", "", Reported::Passed),
        ("fail", "<failure message=\"Failed\"/>", Reported::Failed),
        ("fail", "<failure message=\"Timeout\"/>", Reported::TimedOut),
        (
            "fail",
            "<failure message=\"Subprocess aborted\"/>",
            Reported::Failed,
        ),
        (
            "disabled",
            "<skipped message=\"Disabled\"/>",
            Reported::Skipped,
        ),
        (
            "notrun",
            "<skipped message=\"SKIP_RETURN_CODE=77\"/>",
            Reported::Skipped,
        ),
        (
            "notrun",
            "<skipped message=\"SKIP_REGULAR_EXPRESSION_MATCHED\"/>",
            Reported::Skipped,
        ),
        // CTest counts each of these as a failure, so it is never a skip.
        (
            "notrun",
            "<skipped message=\"Unable to find executable\"/>",
            Reported::Failed,
        ),
        (
            "notrun",
            "<skipped message=\"Fixture dependency failed\"/>",
            Reported::Failed,
        ),
        ("notrun", "", Reported::Failed),
    ] {
        let rows = rows(&report(&[("a", status, inner)]), &listed(&["a"]), None).expect("rows");
        assert_eq!(rows[0].reported, expected, "{status} {inner}");
        assert_eq!(rows[0].id.0, "t a");
        assert_eq!(rows[0].duration, Some(Duration::from_millis(250)));
        let failed = matches!(expected, Reported::Failed | Reported::TimedOut);
        assert_eq!(rows[0].output.contains("a < b & c"), failed, "{inner}");
    }
}

#[test]
fn a_report_that_cannot_be_trusted_gives_no_row() {
    let good = report(&[("a", "run", ""), ("b", "run", "")]);
    let tests = listed(&["a", "b"]);
    assert_eq!(rows(&good, &tests, None).map(|rows| rows.len()), Ok(2));
    let cut = &good[..good.find("<testcase name=\"b\"").expect("the second test")];
    let failed_pass = report(&[
        ("a", "run", "<failure message=\"Failed\"/>"),
        ("b", "run", ""),
    ]);
    for (bad, why) in [
        (cut.to_owned(), "cut off"),
        (good.replace("tests=\"2\"", "tests=\"3\""), "cut off"),
        (good.replace("\"run\"", "\"new\""), "status `new`"),
        (failed_pass, "status `run` Failed"),
        (report(&[("c", "run", "")]), "listed 0"),
        (report(&[("a", "run", ""), ("a", "run", "")]), "listed 1"),
        (String::new(), "cut off"),
    ] {
        let said = rows(&bad, &tests, None).expect_err(why);
        assert!(said.contains(why), "{said}");
    }
}

#[test]
fn tests_of_one_name_are_told_apart_by_their_order() {
    let tests = listed(&["a", "b", "a"]);
    let report_of = |cases: &[(&str, &str, &str)]| rows(&report(cases), &tests, None);
    let failed = "<failure message=\"Failed\"/>";
    let rows = report_of(&[("a", "run", ""), ("b", "run", ""), ("a", "fail", failed)]);
    let rows = rows.expect("rows");
    let ids: Vec<&str> = rows.iter().map(|row| row.id.0.as_str()).collect();
    assert_eq!(ids, ["t a", "t b", "t a [#2]"]);
    assert_eq!(rows[2].reported, Reported::Failed);
    // One of the two alone could be either, so neither gets its result.
    let one = report_of(&[("a", "run", "")]).expect_err("one of two");
    assert!(one.contains("listed 2"), "{one}");
}

#[test]
fn a_line_of_ctest_gives_the_result_at_once() {
    let tests = listed(&["a", "two words", "odd ..b", "same", "same"]);
    for (text, expected) in [
        (
            " 1/15 Test  #7: a ................   Passed    0.00 sec",
            Some(("t a", Reported::Passed)),
        ),
        (
            "12/15 Test #10: two words ........***Failed    0.01 sec",
            Some(("t two words", Reported::Failed)),
        ),
        (
            " 2/15 Test  #1: a ................***Timeout   0.30 sec",
            Some(("t a", Reported::TimedOut)),
        ),
        (
            " 2/15 Test  #1: a ................***Skipped   0.00 sec",
            Some(("t a", Reported::Skipped)),
        ),
        (
            " 2/15 Test  #1: a ................***Not Run (Disabled)   0.00 sec",
            Some(("t a", Reported::Skipped)),
        ),
        (
            " 2/15 Test  #1: a ................***Not Run   0.00 sec",
            Some(("t a", Reported::Failed)),
        ),
        (
            " 2/15 Test  #1: a ................Subprocess aborted***Exception:   0.12 sec",
            Some(("t a", Reported::Failed)),
        ),
        (
            " 2/15 Test  #1: same .............   Passed    0.00 sec",
            None,
        ),
        (
            " 2/15 Test  #1: other ............   Passed    0.00 sec",
            None,
        ),
        ("      Start  1: a", None),
        ("a Test  #1: a ....   Passed    0.00 sec", None),
    ] {
        let row = line(text, &tests);
        let seen = row.as_ref().map(|row| (row.id.0.as_str(), row.reported));
        assert_eq!(seen, expected, "{text}");
    }
}

#[test]
fn a_start_names_its_test_and_no_other_line_does() {
    let tests = listed(&["a", "b: c", "twice", "twice"]);
    let start = |line: &str| super::start(line, &tests).map(|id| id.0.clone());
    assert!(start("    Start 1: a").is_some());
    assert_eq!(start("    Start 1: a"), start("      Start  1: a"));
    assert!(start("    Start 2: b: c").is_some());
    for line in [
        "    Start 3: twice",
        "    Start 9: gone",
        "    Start a: a",
        "1/2 Test #1: a ....   Passed    0.02 sec",
        "Start",
    ] {
        assert_eq!(start(line), None, "{line}");
    }
}
