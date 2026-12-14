use super::*;
use fastgate_run::{CaseId, CaseResult, Reported};

fn ran(red: bool) -> Ran {
    let mut ran = Ran::default();
    ran.files.insert("a.py".to_owned(), 1.0);
    if red {
        let row = CaseResult::new(CaseId("a.py test".to_owned()), Reported::Failed, None);
        ran.failed.push(("a.py".to_owned(), row));
    }
    ran
}

#[test]
fn a_search_ends_with_the_first_process_that_cures_the_file() {
    let mut search = Search {
        file: "a.py",
        found: None,
    };
    search.ended(0, &ran(true).whole());
    // It passed there, but its process has no proper end.
    search.ended(1, &ran(false));
    assert_eq!(search.until(0, &ran(false)), None);
    search.ended(3, &ran(false).whole());
    search.ended(2, &ran(false).whole());
    assert_eq!(search.until(0, &ran(false)), Some(Vec::new()));
    assert_eq!(search.found, Some(3));
}
