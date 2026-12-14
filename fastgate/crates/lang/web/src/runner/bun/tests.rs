use super::*;

const REPORT: &str = r#"<testsuites name="bun test" tests="5" failures="0" skipped="1">
  <testsuite name="a.test.ts" file="a.test.ts" tests="4" failures="0" skipped="1">
    <testsuite name="math" file="a.test.ts" tests="2" failures="0" skipped="0">
      <testsuite name="deep" file="a.test.ts" tests="2" failures="0" skipped="0">
        <testcase name="adds" classname="deep &gt; math" time="0.1" file="a.test.ts"/>
        <testcase name="adds" classname="deep &gt; math" time="0.1" file="a.test.ts"/>
      </testsuite>
    </testsuite>
    <testcase name="top" classname="" time="0.1" file="a.test.ts"/>
    <testcase name="later" classname="" time="0" file="a.test.ts"><skipped/></testcase>
  </testsuite>
  <testsuite name="b.test.ts" file="b.test.ts" tests="1" failures="0" skipped="0">
    <testcase name="top" classname="" time="0.1" file="b.test.ts"/>
  </testsuite>
</testsuites>"#;

const WHOLE: &str = "b.test.ts:
(pass) top (attempt 3) [20.08ms]

a.test.ts:
a line of a test:
(pass) math > deep > adds [0.02ms]
(pass) math > deep > adds
(pass) top
(skip) later";

/// Each case with its number of retries, after Bun printed `text`.
fn tried(text: &str) -> Vec<(String, Option<usize>)> {
    let mut printed = Printed::default();
    text.lines().for_each(|line| printed.line(line));
    let mut rows = junit::parse_by_suite(REPORT).expect("a report");
    printed.count_tries(&mut rows);
    in_project(Path::new("/p"), Path::new("/p/web/ui"), &mut rows);
    for row in &rows {
        assert_eq!(row.earlier.len(), row.retries.unwrap_or(0));
    }
    rows.into_iter()
        .map(|row| (row.id.0, row.retries))
        .collect()
}

fn own(want: &[(&str, Option<usize>)]) -> Vec<(String, Option<usize>)> {
    let cases = want.iter();
    cases
        .map(|(id, tries)| (format!("web/ui/{id}"), *tries))
        .collect()
}

#[test]
fn each_case_has_its_file_its_suites_and_its_retries() {
    let want = own(&[
        ("a.test.ts math > deep > adds", Some(0)),
        ("a.test.ts math > deep > adds#2", Some(0)),
        ("a.test.ts top", Some(0)),
        ("a.test.ts later", None),
        ("b.test.ts top", Some(2)),
    ]);
    assert_eq!(tried(WHOLE), want);
}

#[test]
fn a_case_bun_did_not_print_leaves_every_pass_without_its_proof() {
    for text in [
        WHOLE.replace("(pass) math > deep > adds\n", ""),
        format!("{WHOLE}\n(pass) printed by a test"),
    ] {
        let found = tried(&text);
        let proved = found.iter().filter(|(_, tries)| *tries == Some(0));
        assert_eq!(proved.count(), 0, "{text}");
        assert_eq!(found[4].1, Some(2), "a second try that was seen stays seen");
    }
}

/// Bun prints a name with a line break over several lines, and its report keeps it whole.
#[test]
fn a_name_with_a_line_break_is_found_and_so_is_its_second_try() {
    let one = "<testsuite name='a.test.ts' file='a.test.ts' tests='1'>\
               <testcase name='value {&#10; a&#10;} end' time='0.1' file='a.test.ts'/></testsuite>";
    for (text, want) in [
        ("value {\n a\n} end [0.02ms]", 0),
        ("value {\n a\n} end (attempt 2)\nits output (attempt 4)", 1),
        ("value {\n a\n} end [0.02ms]\nits output (attempt 4)", 0),
    ] {
        let mut printed = Printed::default();
        let text = format!("a.test.ts:\n(pass) {text}");
        text.lines().for_each(|line| printed.line(line));
        let mut rows = junit::parse_by_suite(one).expect("a report");
        printed.count_tries(&mut rows);
        assert_eq!(rows[0].retries, Some(want), "{text}");
    }
}

#[test]
fn an_error_between_the_cases_is_read_with_its_message() {
    let mut printed = Printed::default();
    let text = "# Unhandled error between tests\n---\nerror: Cannot find './x'\nerror: more\n---";
    text.lines().for_each(|line| printed.line(line));
    assert_eq!(printed.errors, ["error: Cannot find './x'"]);
}
