use super::*;

const REPORT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="command-run" tests="4" failures="2">
  <testsuite name="probe" tests="4">
<testcase name="tests::fast" classname="probe" time="0.003"/>
<testcase name="tests::fails" classname="probe" time="0.004">
  <failure message="thread &apos;tests::fails&apos; panicked at src/lib.rs:5:26" type="test failure with exit code 101">assertion `left == right` failed: one &lt; two</failure>
  <system-out>running 1 test</system-out>
</testcase>
<testcase name="tests::slow" classname="probe" time="3.001">
  <failure type="test timeout">timed out</failure>
</testcase>
<testcase name="tests::skip" classname="probe"><skipped/></testcase>
  </testsuite>
</testsuites>"#;

#[test]
fn junit_reads_into_cases() {
    let cases = parse(REPORT).expect("parses");
    assert_eq!(cases.len(), 4);
    assert_eq!(cases[0].id.0, "probe tests::fast");
    assert_eq!(cases[0].reported, Reported::Passed);
    assert_eq!(cases[0].retries, None);
    assert_eq!(cases[0].duration, Some(Duration::from_millis(3)));
    assert_eq!(cases[1].reported, Reported::Failed);
    assert_eq!(
        cases[1].message.as_deref(),
        Some("thread 'tests::fails' panicked at src/lib.rs:5:26")
    );
    assert!(cases[1].output.contains("one < two"), "{}", cases[1].output);
    assert!(cases[1].output.contains("running 1 test"));
    assert_eq!(cases[2].reported, Reported::TimedOut);
    assert_eq!(cases[3].reported, Reported::Skipped);
}

#[test]
fn each_case_must_supply_its_own_retry_count() {
    let xml = r#"<testsuite>
      <properties><property name="fastgate.retries" value="0"/></properties>
      <testcase name="unknown"/>
      <testcase name="known"><properties><property name="fastgate.retries" value="0"/></properties></testcase>
      <testcase name="retried"><properties><property name="fastgate.retries" value="2"/></properties></testcase>
    </testsuite>"#;
    let cases = parse(xml).expect("parses");
    assert_eq!(cases[0].retries, None);
    assert_eq!(cases[1].retries, Some(0));
    assert_eq!(cases[2].retries, Some(2));
    assert_eq!(cases[2].earlier, [None, None]);
}

#[test]
fn bad_retry_counts_invalidate_a_report() {
    let property = |value: &str| format!(r#"<property name="fastgate.retries" value="{value}"/>"#);
    let zero = property("0");
    for details in [
        format!("<properties>{zero}{zero}</properties>"),
        format!("<properties>{zero}</properties><flakyFailure/>"),
        format!("<properties>{}</properties>", property("-1")),
        format!("<properties>{}</properties>", property("100001")),
    ] {
        let xml = format!(r#"<testsuite><testcase name="one">{details}</testcase></testsuite>"#);
        let error = parse(&xml).expect_err(&xml);
        assert!(
            error.contains("retry") || error.contains("fastgate.retries"),
            "{error}"
        );
    }
}

#[test]
fn an_unknown_retry_count_marks_a_flaky_pass_without_giving_it_a_number() {
    let marker = r#"<property name="fastgate.retry-count-unknown" value="true"/>"#;
    let report = |details: &str| {
        format!(
            r#"<testsuite><testcase name="one"><properties>{details}</properties></testcase></testsuite>"#
        )
    };
    let cases = parse(&report(marker)).expect("accepts unknown retry counts");
    assert!(cases[0].flaky());
    assert_eq!(cases[0].retries, None);

    let zero = r#"<property name="fastgate.retries" value="0"/>"#;
    for details in [format!("{marker}{marker}"), format!("{marker}{zero}")] {
        assert!(parse(&report(&details)).is_err(), "{details}");
    }
    assert!(parse(&report(&marker.replace("true", "false"))).is_err());
}

#[test]
fn repeated_text_inside_one_failure_is_kept() {
    let xml = r#"<testsuite><testcase name="a"><failure>left: &quot;abc&quot; but expected &lt;foo&gt; got &lt;foo&gt;</failure></testcase></testsuite>"#;
    let cases = parse(xml).expect("parses");
    assert_eq!(
        cases[0].output,
        "left: \"abc\" but expected <foo> got <foo>"
    );
}

#[test]
fn an_empty_or_foreign_or_cut_document_is_not_a_report() {
    for doc in [
        "",
        "  \n",
        "<html/>",
        "<html><body/></html>",
        "<testsuites>",
        "<testsuite/><x/>",
    ] {
        assert!(parse(doc).is_err(), "{doc:?} was read as a report");
    }
    assert_eq!(parse("<testsuites/>").expect("an empty report").len(), 0);
}

#[test]
fn a_broken_report_is_an_error() {
    assert!(parse("<testsuite><testcase classname=\"x\"/></testsuite>").is_err());
    assert!(parse("<testsuite><testcase name=\"a\" time=\"soon\"/></testsuite>").is_err());
    assert!(parse("<testsuite><testcase name=\"a\"></testsuite>").is_err());
}

#[test]
fn earlier_attempts_of_a_retried_case_are_kept() {
    let xml = r#"<testsuites tests="2"><testsuite name="s">
<testcase name="flaky" classname="s" time="0.2"><flakyFailure time="0.5" message="m">boom</flakyFailure><flakyFailure/></testcase>
<testcase name="bad" classname="s" time="0.1"><failure>no</failure><rerunFailure time="0.3">no</rerunFailure></testcase>
</testsuite></testsuites>"#;
    let cases = parse(xml).expect("parses");
    assert_eq!(cases[0].reported, Reported::Passed);
    assert_eq!(cases[0].earlier, [Some(Duration::from_millis(500)), None]);
    assert_eq!(cases[0].retries, Some(2));
    assert_eq!(cases[1].reported, Reported::Failed);
    assert_eq!(cases[1].earlier, [Some(Duration::from_millis(300))]);
    assert_eq!(cases[1].retries, Some(1));
}

#[test]
fn a_report_whose_count_disagrees_with_its_cases_is_an_error() {
    let two = r#"<testsuites tests="2"><testsuite><testcase name="a"/></testsuite></testsuites>"#;
    assert!(parse(two).expect_err("short").contains("says 2"));
    let odd = r#"<testsuite tests="many"><testcase name="a"/></testsuite>"#;
    assert!(parse(odd).is_err());
    let one = r#"<testsuite tests="1"><testcase name="a"/></testsuite>"#;
    assert_eq!(parse(one).expect("parses").len(), 1);
}

#[test]
fn a_case_nested_in_another_never_erases_the_outer_failure() {
    let xml = r#"<testsuite><testcase name="outer"><failure>boom</failure><testcase name="inner"></testcase></testcase><testcase name="peer"/></testsuite>"#;
    assert!(parse(xml).expect_err("nested").contains("inside another"));
}

#[test]
fn a_case_both_failed_and_skipped_is_not_a_report() {
    for xml in [
        r#"<testsuite><testcase name="a"><failure>no</failure><skipped/></testcase></testsuite>"#,
        r#"<testsuite><testcase name="a"><skipped/><error>no</error></testcase></testsuite>"#,
    ] {
        assert!(parse(xml).expect_err(xml).contains("both"), "{xml}");
    }
}

#[test]
fn an_outcome_outside_any_case_is_not_dropped() {
    let xml = r#"<testsuite><failure>setup failed</failure><testcase name="a"/></testsuite>"#;
    assert!(parse(xml).expect_err("outside").contains("outside any"));
}

#[test]
fn an_element_whose_text_lies_inside_another_is_still_kept() {
    let xml = r#"<testsuite><testcase name="a"><failure>boom</failure><system-out>boom and more</system-out><system-err>more</system-err></testcase></testsuite>"#;
    let cases = parse(xml).expect("parses");
    assert!(
        cases[0].output.lines().any(|l| l == "more"),
        "{:?}",
        cases[0].output
    );
}

/// A producer's fresh folder for a report.
fn claimed(dir: &tempfile::TempDir) -> fastgate_base::fs::claimed::Claimed {
    fastgate_base::fs::claimed::Claimed::claim(&dir.path().join("run")).expect("claim")
}

#[test]
fn a_linked_report_is_refused_and_what_it_points_at_is_left_alone() {
    let dir = tempfile::tempdir().expect("temp");
    let outside = dir.path().join("outside.xml");
    let xml = r#"<testsuite tests="1"><testcase name="a" time="0.01"/></testsuite>"#;
    std::fs::write(&outside, xml).expect("write");
    let run = claimed(&dir);
    fastgate_base::fs::link::symlink(&outside, &run.path().join("junit.xml")).expect("link");
    let read = read_kept(&run, "junit.xml", &|x: &str| x.replace("a", "MASKED"));
    assert!(read.is_err(), "a link is not the runner's report: {read:?}");
    assert_eq!(
        std::fs::read_to_string(&outside).expect("read"),
        xml,
        "never written through"
    );
}

#[test]
fn a_hard_link_to_another_report_is_refused() {
    let dir = tempfile::tempdir().expect("temp");
    let xml = r#"<testsuite tests="1"><testcase name="a" time="0.01"/></testsuite>"#;
    let run = claimed(&dir);
    let old = dir.path().join("old.xml");
    std::fs::write(&old, xml).expect("write");
    std::fs::hard_link(&old, run.path().join("junit.xml")).expect("link");
    let read = read_kept(&run, "junit.xml", &|x: &str| x.to_owned());
    assert!(read.is_err(), "a second name of another file: {read:?}");
}

#[test]
fn a_bad_report_is_masked_all_the_same() {
    let dir = tempfile::tempdir().expect("temp");
    let run = claimed(&dir);
    let report = run.path().join("junit.xml");
    let mut not_utf8 = b"<testsuite>SECRET ".to_vec();
    not_utf8.push(0xff);
    not_utf8.extend_from_slice(b"</testsuite>");
    for raw in [b"<html>the token is SECRET</html>".to_vec(), not_utf8] {
        std::fs::write(&report, &raw).expect("write");
        let read = read_kept(&run, "junit.xml", &|x: &str| {
            x.replace("SECRET", "[masked]")
        });
        assert!(read.is_err(), "{read:?}");
        let kept = String::from_utf8_lossy(&std::fs::read(&report).expect("read")).into_owned();
        assert!(!kept.contains("SECRET"), "{kept}");
    }
}

#[test]
fn the_rows_read_are_masked_and_names_masking_joins_are_numbered() {
    let dir = tempfile::tempdir().expect("temp");
    let run = claimed(&dir);
    let xml = r#"<testsuite tests="2" failures="1"><testcase name="a SECRET1"><failure message="m SECRET1">o SECRET1</failure></testcase><testcase name="a SECRET2"/></testsuite>"#;
    std::fs::write(run.path().join("junit.xml"), xml).expect("write");
    let mask = |x: &str| {
        x.replace("SECRET1", "[masked]")
            .replace("SECRET2", "[masked]")
    };
    let rows = read_kept(&run, "junit.xml", &mask)
        .expect("read")
        .expect("rows");
    let shown = format!("{rows:?}");
    assert!(!shown.contains("SECRET"), "{shown}");
    let ids: Vec<_> = rows.iter().map(|row| row.id.0.as_str()).collect();
    assert_eq!(ids, ["a [masked] [#1]", "a [masked] [#2]"]);
}

#[test]
fn a_suite_whose_totals_its_cases_do_not_bear_out_is_not_a_report() {
    for (xml, what) in [
        (
            r#"<testsuites><testsuite name="s" tests="1" failures="1"><testcase name="a"/></testsuite></testsuites>"#,
            "a failure no case shows",
        ),
        (
            r#"<testsuites><testsuite name="s" errors="1"><testcase name="a"/></testsuite></testsuites>"#,
            "an error no case shows",
        ),
        (
            r#"<testsuite name="s" tests="2" skipped="1"><testcase name="a"/><testcase name="b"/></testsuite>"#,
            "a skip no case shows",
        ),
        (
            r#"<testsuites tests="1" failures="0"><testsuite name="s"><testcase name="a"><failure>x</failure></testcase></testsuite></testsuites>"#,
            "a failure the root does not count",
        ),
        (
            r#"<testsuites><testsuite name="outer" tests="2"><testsuite name="inner" tests="1"><testcase name="a"/></testsuite></testsuite></testsuites>"#,
            "a nested suite's case counted once too few",
        ),
        (
            r#"<testsuites><testsuite name="s" failures="1"/></testsuites>"#,
            "an empty suite that counts a failure",
        ),
    ] {
        assert!(parse(xml).is_err(), "{what}: {xml}");
    }
    let whole = r#"<testsuites tests="3" failures="1" errors="0" skipped="1"><testsuite name="s" tests="3" failures="1" errors="0" skipped="1"><testcase name="a"/><testcase name="b"><failure>x</failure></testcase><testcase name="c"><skipped/></testcase></testsuite></testsuites>"#;
    assert_eq!(parse(whole).expect("its totals hold").len(), 3);
}

#[test]
fn elements_that_differ_only_in_their_spaces_are_both_kept() {
    let xml = r#"<testsuite><testcase name="a"><failure>boom</failure><system-out>  boom
</system-out></testcase></testsuite>"#;
    let cases = parse(xml).expect("parses");
    assert_eq!(cases[0].output, "boom\n  boom\n", "{:?}", cases[0].output);
}

#[test]
fn disabled_and_not_run_rows_can_never_be_passes() {
    let disabled =
        r#"<testsuite tests="1" disabled="1"><testcase name="a" status="notrun"/></testsuite>"#;
    assert_eq!(
        parse(disabled).expect("report")[0].reported,
        Reported::Skipped
    );
    assert!(parse(&disabled.replace("notrun", "run")).is_err());
    assert!(parse(&disabled.replace("notrun", "later")).is_err());
    assert!(
        parse(&format!(
            r#"<testsuite failures="{}" errors="1"/>"#,
            usize::MAX
        ))
        .is_err()
    );
}

/// Each report is one that the tool wrote, cut to its outcomes: CTest 3.28, Ginkgo 2 and behave 1.3.
#[test]
fn each_tools_own_words_for_an_outcome_are_read() {
    use Reported::{Failed, Passed, Skipped, TimedOut};
    let ctest = r#"<testsuite name="(empty)" tests="4" failures="2" disabled="1" skipped="0">
        <testcase name="ok" classname="ok" time="0.001" status="run"/>
        <testcase name="bad" time="0.002" status="fail"><failure message="Failed"/></testcase>
        <testcase name="slow" time="1.02" status="fail"><failure message="Timeout"/></testcase>
        <testcase name="off" time="0" status="disabled"/>
        </testsuite>"#;
    let ginkgo = r#"<testsuites tests="4" disabled="1" errors="1" failures="1">
        <testsuite name="all" tests="4" disabled="1" skipped="0" errors="1" failures="1">
        <testcase name="passes" status="passed" time="0.1"/>
        <testcase name="hangs" status="timedout"><failure type="timedout">late</failure></testcase>
        <testcase name="panics" status="panicked"><error type="panicked">oh</error></testcase>
        <testcase name="waits" status="pending"><skipped message="pending"/></testcase>
        </testsuite></testsuites>"#;
    let behave = r#"<testsuite name="a.a" tests="3" errors="1" failures="0" skipped="2">
        <testcase name="hook" status="hook_error"><error type="ValueError">oh</error></testcase>
        <testcase name="skips" status="skipped"><skipped/></testcase>
        <testcase name="later" status="untested"><skipped/></testcase>
        </testsuite>"#;
    for (report, ends) in [
        (ctest, &[Passed, Failed, Failed, Skipped][..]),
        (ginkgo, &[Passed, TimedOut, Failed, Skipped]),
        (behave, &[Failed, Skipped, Skipped]),
    ] {
        let cases = parse(report).expect("a report");
        let read: Vec<_> = cases.iter().map(|case| case.reported).collect();
        assert_eq!(read, ends, "{report}");
    }
}

#[test]
fn distinct_nonempty_whitespace_elements_are_kept() {
    let xml = "<testsuite><testcase name=\"a\"><system-out>  </system-out><system-err>\t </system-err></testcase></testsuite>";
    assert_eq!(parse(xml).expect("report")[0].output, "  \n\t ");
}

#[test]
fn unknown_outcomes_or_orphan_reruns_never_default_to_pass() {
    for outcome in ["<aborted/>", "<rerunError/>", "<rerunFailure/>"] {
        let xml = format!("<testsuite><testcase name='a'>{outcome}</testcase></testsuite>");
        assert!(parse(&xml).is_err(), "{xml}");
    }
    let wrong =
        "<testsuite failures='1' errors='0'><testcase name='a'><error/></testcase></testsuite>";
    assert!(parse(wrong).is_err());
}

#[test]
fn metadata_cannot_supply_cases_or_outcomes() {
    for xml in [
        "<testsuite><properties><property><testcase name='a'/></property></properties></testsuite>",
        "<testsuites><property><testsuite><testcase name='a'/></testsuite></property></testsuites>",
        "<testsuite><testcase name='a'><properties><failure/></properties></testcase></testsuite>",
    ] {
        assert!(parse(xml).is_err(), "{xml}");
    }
}

#[test]
fn all_junit_attributes_are_validated_even_after_deciding_fields() {
    let xml = "<testsuite><testcase name='a' classname='s' time='0' status='passed' result='passed' status='failed'/></testsuite>";
    assert!(parse(xml).is_err());
}

#[test]
fn distinct_assertion_messages_survive_in_report_order() {
    let xml = "<testsuite><testcase name='a'><failure message='first'/><failure message='second'/><failure message='first'/></testcase></testsuite>";
    let cases = parse(xml).expect("report");
    assert_eq!(cases[0].message.as_deref(), Some("first\nsecond"));
}

#[test]
fn a_case_can_be_named_by_the_suites_it_lies_in() {
    let xml = r#"<testsuites name="all"><testsuite name="a b.ts">
      <testcase name="top" classname=""/>
      <testsuite name="outer"><testsuite name="inner">
        <testcase name="one" classname="inner &gt; outer"/>
      </testsuite></testsuite>
    </testsuite></testsuites>"#;
    let ids = |rows: Vec<CaseResult>| rows.into_iter().map(|row| row.id.0).collect::<Vec<_>>();
    assert_eq!(
        ids(parse_by_suite(xml).expect("parses")),
        ["a b.ts top", "a b.ts outer > inner > one"]
    );
    assert_eq!(
        ids(parse(xml).expect("parses")),
        ["top", "inner > outer one"]
    );
}

/// Node 24's JUnit reporter, with paths and host removed and the error stack shortened.
#[test]
fn node_reports_top_level_tests_alone_and_beside_a_suite() {
    let alone = r#"<?xml version="1.0" encoding="utf-8"?>
<testsuites>
    <testcase name="alone" time="0.000361" classname="test" file="alone.mjs"/>
    <!-- tests 1 -->
    <!-- suites 0 -->
    <!-- pass 1 -->
    <!-- fail 0 -->
    <!-- cancelled 0 -->
    <!-- skipped 0 -->
    <!-- todo 0 -->
    <!-- duration_ms 33.546236 -->
</testsuites>"#;
    let cases = parse(alone).unwrap();
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0].id.0, "test alone");
    assert_eq!(cases[0].reported, Reported::Passed);
    let cases = parse(NODE_MIXED).unwrap();
    let results: Vec<_> = cases
        .iter()
        .map(|c| (c.id.0.as_str(), c.reported))
        .collect();
    assert_eq!(
        results,
        [
            ("test top", Reported::Passed),
            ("group inside", Reported::Passed),
            ("test later", Reported::Skipped),
            ("test broken", Reported::Failed),
        ]
    );
    assert_eq!(cases[3].message.as_deref(), Some("failed"));
    let missing = NODE_MIXED
        .lines()
        .filter(|line| !line.contains("name=\"top\""))
        .collect::<String>();
    assert!(parse(&missing).is_err());
}

const NODE_MIXED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<testsuites>
    <testcase name="top" time="0.000370" classname="test" file="mixed.mjs"/>
    <testsuite name="group" time="0.000175" disabled="0" errors="0" tests="1" failures="0" skipped="0">
        <testcase name="inside" time="0.000056" classname="group" file="mixed.mjs"/>
    </testsuite>
    <testcase name="later" time="0.000040" classname="test" file="mixed.mjs">
        <skipped type="skipped" message="true"/>
    </testcase>
    <testcase name="broken" time="0.000099" classname="test" file="mixed.mjs" failure="failed">
        <failure type="testCodeFailure" message="failed">[Error [ERR_TEST_FAILURE]: failed]</failure>
    </testcase>
    <!-- tests 4 -->
    <!-- suites 1 -->
    <!-- pass 2 -->
    <!-- fail 1 -->
    <!-- cancelled 0 -->
    <!-- skipped 1 -->
    <!-- todo 0 -->
    <!-- duration_ms 35.103456 -->
</testsuites>"#;

#[test]
fn a_mixed_report_must_be_whole_and_match_each_total() {
    let declared = NODE_MIXED.replace(
        "<testsuites>",
        r#"<testsuites tests="4" failures="1" skipped="1" errors="0">"#,
    );
    assert_eq!(parse(&declared).unwrap().len(), 4);
    for bad in [
        declared.replace("tests=\"4\"", "tests=\"5\""),
        declared.replace("failures=\"1\"", "failures=\"0\""),
        declared.replace("skipped=\"1\"", "skipped=\"0\""),
        declared.replace("tests=\"1\"", "tests=\"2\""),
        declared.replace("</testsuites>", ""),
        declared.replace("name=\"top\"", ""),
        declared.replace("name=\"top\"", "name=\"top\" name=\"other\""),
    ] {
        assert!(parse(&bad).is_err(), "{bad}");
    }
}
