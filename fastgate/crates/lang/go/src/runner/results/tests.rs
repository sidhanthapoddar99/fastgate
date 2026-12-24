use super::*;
use fastgate_run::Replay;

/// Keeps what reached the run's progress.
#[derive(Default)]
struct Shown(Vec<CaseResult>);

impl ResultSink for Shown {
    fn case(&mut self, result: CaseResult) {
        self.0.push(result);
    }
}

fn read(lines: &[&str]) -> (Results, Shown) {
    let (mut results, mut shown) = (Results::default(), Shown::default());
    for line in lines {
        results.line(line, &mut shown, &str::to_owned);
    }
    (results, shown)
}

#[test]
fn overlapping_packages_keep_cases_and_subtest_output_with_their_own_package() {
    let (results, shown) = read(&[
        r#"{"Action":"start","Package":"example.test/a"}"#,
        r#"{"Action":"start","Package":"example.test/b"}"#,
        r#"{"Action":"output","Package":"example.test/a","Test":"TestSame/sub","Output":"a subtest"}"#,
        r#"{"Action":"output","Package":"example.test/b","Test":"TestSame","Output":"b test"}"#,
        r#"{"Action":"fail","Package":"example.test/b","Test":"TestSame","Elapsed":0.02}"#,
        r#"{"Action":"fail","Package":"example.test/b"}"#,
        r#"{"Action":"fail","Package":"example.test/a","Test":"TestSame/sub","Elapsed":0.01}"#,
        r#"{"Action":"fail","Package":"example.test/a","Test":"TestSame","Elapsed":0.03}"#,
        r#"{"Action":"fail","Package":"example.test/a"}"#,
    ]);
    let rows = &results.rows;
    assert_eq!(rows, &shown.0);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id.0, "example.test/b TestSame");
    assert_eq!(rows[0].output, "b test");
    assert_eq!(rows[1].id.0, "example.test/a TestSame");
    assert_eq!(rows[1].output, "a subtest");
    assert_eq!(rows[1].duration, Some(Duration::from_millis(30)));
    assert!(results.unexplained_failure().is_none());
    assert!(results.packages.complete([].into_iter()).is_ok());
    assert_eq!(results.fault, None);
}

const CACHED: [&str; 5] = [
    r#"{"Action":"start","Package":"p"}"#,
    r#"{"Action":"run","Package":"p","Test":"TestA"}"#,
    r#"{"Action":"pass","Package":"p","Test":"TestA","Elapsed":0.5}"#,
    r#"{"Action":"output","Package":"p","Output":"ok  \tp\t(cached)\n"}"#,
    r#"{"Action":"pass","Package":"p","Elapsed":0}"#,
];

#[test]
fn a_replayed_package_waits_for_its_answer_to_be_taken_and_keeps_its_times() {
    let (mut results, mut shown) = read(&CACHED);
    let slowest = Duration::from_millis(500);
    assert_eq!(results.replayed().collect::<Vec<_>>(), [("p", slowest)]);
    assert!(!results.saved());
    assert!(results.rows.is_empty() && shown.0.is_empty());
    results.settle(&mut shown);
    assert_eq!(results.rows, shown.0);
    assert_eq!(results.rows[0].replayed, Replay::Tool);
    assert_eq!(results.rows[0].duration, Some(slowest));
    assert_eq!(results.cases.len(), 1);
}

#[test]
fn a_withdrawn_package_counts_only_by_its_second_run() {
    let (mut results, mut shown) = read(&CACHED);
    results.withdraw("p");
    assert!(results.packages.complete(["p"].into_iter()).is_err());
    for line in [
        r#"{"Action":"start","Package":"p"}"#,
        r#"{"Action":"run","Package":"p","Test":"TestA"}"#,
        r#"{"Action":"fail","Package":"p","Test":"TestA","Elapsed":0.1}"#,
        r#"{"Action":"fail","Package":"p"}"#,
    ] {
        results.line(line, &mut shown, &str::to_owned);
    }
    results.settle(&mut shown);
    assert_eq!(results.fault, None);
    assert_eq!(results.rows.len(), 1);
    assert_eq!(results.rows[0].reported, Reported::Failed);
    assert_eq!(results.rows[0].replayed, Replay::No);
}

#[test]
fn a_case_with_no_end_in_a_passed_package_is_a_fault_and_stays_selected() {
    let (results, _) = read(&[
        r#"{"Action":"start","Package":"p"}"#,
        r#"{"Action":"run","Package":"p","Test":"TestA"}"#,
        r#"{"Action":"run","Package":"p","Test":"TestLost"}"#,
        r#"{"Action":"pass","Package":"p","Test":"TestA","Elapsed":0.5}"#,
        r#"{"Action":"output","Package":"p","Output":"ok  \tp\t0.5s\n"}"#,
        r#"{"Action":"pass","Package":"p"}"#,
    ]);
    let fault = results.fault.expect("a fault");
    assert!(fault.contains("TestLost"), "{fault}");
    assert!(results.cases.contains(&CaseId("p TestLost".into())));
}

#[test]
fn a_package_that_started_needs_its_end_and_keeps_what_it_showed() {
    let (mut results, mut shown) = read(&CACHED[..3]);
    assert!(results.packages.complete([].into_iter()).is_err());
    results.stop(&mut shown);
    assert_eq!(results.rows.len(), 1);
    assert_eq!(results.rows[0].replayed, Replay::No);
}

#[test]
fn a_package_that_passes_without_a_case_is_named_unless_it_has_none() {
    let line = |notes: &str| {
        format!(r#"{{"Action":"output","Package":"p","Output":"ok  \tp\t0.5s{notes}\n"}}"#)
    };
    for (notes, silent) in [("", 1), (" [no tests to run]", 0)] {
        let (results, _) = read(&[
            r#"{"Action":"start","Package":"p"}"#,
            &line(notes),
            r#"{"Action":"pass","Package":"p"}"#,
        ]);
        assert_eq!(results.silent.len(), silent, "{notes}");
    }
}

/// What becomes of `TestA` in a package that runs it once for each of `runs`, as a `TestMain` that
/// calls `m.Run` twice does. `None` is a run that never ends.
fn repeated(runs: &[Option<(&str, f64)>]) -> Results {
    let event =
        |action: &str, more: &str| format!(r#"{{"Action":"{action}","Package":"p"{more}}}"#);
    let mut lines = vec![event("start", "")];
    let mut failed = false;
    for run in runs {
        lines.push(event("run", r#","Test":"TestA""#));
        if let Some((end, seconds)) = run {
            failed |= *end == "fail";
            lines.push(event(
                end,
                &format!(r#","Test":"TestA","Elapsed":{seconds}"#),
            ));
        }
    }
    failed |= runs.contains(&None);
    if !failed {
        lines.push(event("output", r#","Output":"ok  \tp\t0.5s\n""#));
    }
    lines.push(event(if failed { "fail" } else { "pass" }, ""));
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (results, shown) = read(&lines);
    assert_eq!(results.rows, shown.0);
    assert_eq!(results.fault, None);
    assert_eq!(results.cases.len(), 1, "one case: {:?}", results.cases);
    results
}

#[test]
fn a_case_that_runs_twice_is_one_case_with_its_longest_time() {
    let results = repeated(&[Some(("pass", 0.3)), Some(("pass", 0.1))]);
    assert_eq!(results.rows.len(), 1);
    assert_eq!(results.rows[0].reported, Reported::Passed);
    assert_eq!(results.rows[0].duration, Some(Duration::from_millis(300)));
    for runs in [["skip", "pass"], ["pass", "skip"]] {
        let results = repeated(&runs.map(|end| Some((end, 0.1))));
        assert_eq!(results.rows[0].reported, Reported::Passed, "{runs:?}");
    }
    let results = repeated(&[Some(("skip", 0.0)), Some(("skip", 0.0))]);
    assert_eq!(results.rows[0].reported, Reported::Skipped);
}

#[test]
fn a_failure_in_any_run_of_a_case_stands() {
    for runs in [["pass", "fail"], ["fail", "pass"], ["fail", "fail"]] {
        let results = repeated(&runs.map(|end| Some((end, 0.1))));
        assert_eq!(results.rows.len(), 1, "{runs:?}");
        assert_eq!(results.rows[0].reported, Reported::Failed, "{runs:?}");
    }
    let results = repeated(&[Some(("fail", 0.1)), None]);
    assert_eq!(results.rows[0].reported, Reported::Failed);
}

#[test]
fn a_case_whose_second_run_ended_its_program_failed() {
    let results = repeated(&[Some(("pass", 0.1)), None]);
    assert_eq!(results.rows.len(), 1, "its first run proves nothing");
    assert_eq!(results.rows[0].reported, Reported::Failed);
}

/// The events of package `p`, whose cases `TestA` and `TestB` run and do not end. `more` follows
/// them.
fn unended(more: &[&str]) -> Results {
    let start = [
        r#"{"Action":"start","Package":"p"}"#,
        r#"{"Action":"run","Package":"p","Test":"TestA"}"#,
        r#"{"Action":"pause","Package":"p","Test":"TestA"}"#,
        r#"{"Action":"run","Package":"p","Test":"TestB"}"#,
    ];
    let end = r#"{"Action":"fail","Package":"p"}"#;
    read(&[&start[..], more, &[end]].concat()).0
}

#[test]
fn a_crash_fails_the_case_that_ran_and_not_the_one_that_waited() {
    let signal = |name: &str| {
        format!(r#"{{"Action":"output","Package":"p","Test":"TestB","Output":"signal: {name}\n"}}"#)
    };
    for more in [vec![], vec![signal("segmentation fault (core dumped)")]] {
        let more: Vec<&str> = more.iter().map(String::as_str).collect();
        let results = unended(&more);
        assert_eq!(results.rows.len(), 1, "{:?}", results.rows);
        assert_eq!(results.rows[0].id.0, "p TestB");
        assert_eq!(results.rows[0].reported, Reported::Failed);
        assert_eq!(results.cut, [CaseId("p TestA".into())]);
        assert!(results.unexplained_failure().is_none());
    }
    let results = unended(&[&signal("killed")]);
    assert!(results.rows.is_empty(), "{:?}", results.rows);
    assert_eq!(results.cases.len(), 2);
    assert_eq!(results.unexplained_failure(), Some("p"));
}

#[test]
fn a_panic_is_the_case_that_go_names() {
    let results = unended(&[
        r#"{"Action":"cont","Package":"p","Test":"TestA"}"#,
        r#"{"Action":"output","Package":"p","Test":"TestB","Output":"panic: here\n"}"#,
        r#"{"Action":"fail","Package":"p","Test":"TestB","Elapsed":0.1}"#,
    ]);
    assert_eq!(results.rows.len(), 1, "{:?}", results.rows);
    assert_eq!(results.rows[0].id.0, "p TestB");
    assert_eq!(results.cut, [CaseId("p TestA".into())]);
}

#[test]
fn a_case_runs_from_its_start_to_its_end_and_not_while_it_waits_for_the_others() {
    let running = Arc::<Running>::default();
    let (mut results, mut shown) = (Results::telling(&running), Shown::default());
    let mut after = |action: &str, test: &str| {
        let test = match test {
            "" => String::new(),
            test => format!(r#","Test":"{test}""#),
        };
        let line = format!(r#"{{"Action":"{action}","Package":"p"{test}}}"#);
        results.line(&line, &mut shown, &str::to_owned);
        running.names()
    };
    after("start", "");
    assert_eq!(after("run", "TestA"), ["p TestA"]);
    assert!(after("pause", "TestA").is_empty());
    assert_eq!(after("run", "TestB"), ["p TestB"]);
    assert_eq!(after("run", "TestB/sub"), ["p TestB"]);
    assert_eq!(after("pause", "TestB/sub"), ["p TestB"]);
    assert_eq!(after("cont", "TestA"), ["p TestA", "p TestB"]);
    assert_eq!(after("pass", "TestB/sub"), ["p TestA", "p TestB"]);
    assert_eq!(after("pass", "TestB"), ["p TestA"]);
    assert!(after("fail", "").is_empty(), "its program ended");
}
