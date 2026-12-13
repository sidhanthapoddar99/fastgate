use super::*;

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
    assert!(results.rows[0].replayed);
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
    assert!(!results.rows[0].replayed);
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
    assert!(!results.rows[0].replayed);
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
