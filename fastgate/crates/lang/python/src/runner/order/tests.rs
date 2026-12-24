use super::*;

fn row(id: &str, reported: Reported) -> CaseResult {
    CaseResult::new(fastgate_run::CaseId(id.to_owned()), reported, None)
}

#[test]
fn a_second_look_holds_only_when_all_that_failed_ran_and_passed() {
    let (one, two) = ("a.py test_one", "a.py test_two");
    let failed = |id: &str| row(id, Reported::Failed);
    let (first, other) = (failed(one), failed(two));
    let mut again = Ran::default();
    again.good.push(row(one, Reported::Passed));
    // The file never ended.
    assert!(!holds(&again, "a.py", &[&first]));
    again.files.insert("a.py".to_owned(), 1.0);
    assert!(holds(&again, "a.py", &[&first]));
    // The other case did not run this time.
    assert!(!holds(&again, "a.py", &[&first, &other]));
    // Another case of the file fails now.
    again.failed.push(("a.py".to_owned(), failed(two)));
    assert!(!holds(&again, "a.py", &[&first]));
}

struct Kept(Vec<CaseResult>);

impl fastgate_run::contract::ResultSink for Kept {
    fn case(&mut self, result: CaseResult) {
        self.0.push(result);
    }
}

#[test]
fn a_pass_of_the_second_look_is_no_pass_to_keep() {
    let passes = |id: &str| {
        let mut row = row(id, Reported::Passed);
        row.retries = Some(0);
        row
    };
    let mut again = Ran::default();
    let ids = ["a.py test_one", "a.py test_two", "b.py test_one"];
    again.good = ids.map(passes).to_vec();
    let mut sink = Kept(Vec::new());
    let mut tally = Tally {
        sink: &mut sink,
        rows: vec![passes("a.py test_two")],
        told: BTreeSet::new(),
        faults: Vec::new(),
        warnings: Vec::new(),
        version: None,
        killed: false,
        left_out: &[],
        stop: None,
    };
    second_rows(&again, "a.py", &mut tally);
    // The case that had passed in its group keeps its row, and the other file's is not taken.
    let found = tally
        .rows
        .iter()
        .map(|row| (row.id.0.as_str(), row.retries));
    assert_eq!(
        found.collect::<Vec<_>>(),
        [(ids[1], Some(0)), (ids[0], Some(1))]
    );
    assert!(!fastgate_run::case::proves_zero_retry_pass(&tally.rows));
    assert_eq!(sink.0.len(), 1);
}
