use super::*;
use crate::records::FileRecord;
use fastgate_run::{CaseId, CaseResult, Reported};

/// A process that ran `files` in this order, and in which those of `red` failed.
fn ran(files: &[&str], red: &[&str]) -> Ran {
    let mut ran = Ran::default();
    ran.order = files.iter().map(|&file| file.to_owned()).collect();
    ran.files = files.iter().map(|&file| (file.to_owned(), 1.0)).collect();
    for &file in red {
        let row = CaseResult::new(CaseId(format!("{file} test")), Reported::Failed, None);
        ran.failed.push((file.to_owned(), row));
    }
    ran
}

fn whole(files: &[&str], red: &[&str]) -> Ran {
    ran(files, red).whole()
}

/// A check beside three groups, of which the first was red in `c.py`.
fn started(records: &Records) -> Early<'_> {
    let mut early = Early::new(records, 3);
    let job = early.ended(0, &whole(&["c.py"], &["c.py"]));
    assert!(job.expect("a check").stops);
    early
}

/// The check is dropped, so it is to end at once.
fn dropped(early: &mut Early<'_>, check: &Ran) -> bool {
    early.until(check) == Some(Vec::new())
}

/// What the check is worth when it ends as `check`.
fn found(mut early: Early<'_>, check: Ran) -> Found {
    let group = || whole(&[], &[]);
    early.ended(3, &check);
    let mut all = vec![group(), group(), group(), check];
    let found = early.found(&mut all);
    assert_eq!(all.len(), 3);
    found
}

#[test]
fn the_check_starts_once_and_stops_after_the_last_file_in_doubt() {
    let records = Records::default();
    let mut early = started(&records);
    let job = early.ended(1, &whole(&["e.py"], &["e.py"]));
    assert!(job.is_none());
    assert_eq!(early.until(&ran(&["a.py"], &[])), None);
    early.ended(2, &whole(&["b.py"], &[]));
    let until = early.until(&ran(&["a.py"], &[]));
    assert_eq!(until.expect("the groups ended"), ["c.py", "e.py"]);
    let found = found(early, whole(&["a.py", "b.py", "c.py", "e.py"], &[]));
    assert!(found.ran.is_some());
    assert_eq!(found.beside, BTreeSet::from(["e.py".to_owned()]));
}

#[test]
fn a_run_with_no_file_in_doubt_starts_no_check() {
    let mut records = Records::default();
    for (file, own) in [("own.py", true), ("passed.py", false)] {
        let record = FileRecord {
            passed: !own,
            own,
            ..FileRecord::default()
        };
        records.files.insert(file.to_owned(), record);
    }
    let mut early = Early::new(&records, 3);
    let red = ["own.py", "passed.py"];
    assert!(early.ended(0, &whole(&red, &red)).is_none());
    assert!(early.ended(1, &whole(&["b.py"], &[])).is_none());
    // The last group leaves nothing to run beside.
    assert!(early.ended(2, &whole(&["c.py"], &["c.py"])).is_none());
}

#[test]
fn a_failure_beside_the_groups_drops_the_check() {
    let records = Records::default();
    let mut early = started(&records);
    assert!(dropped(&mut early, &ran(&["a.py"], &["a.py"])));
    early.ended(1, &whole(&["b.py"], &[]));
    early.ended(2, &whole(&["d.py"], &[]));
    // It stays dropped, whatever it says later.
    assert!(dropped(&mut early, &ran(&["a.py"], &[])));
    assert!(found(early, whole(&["a.py", "c.py"], &[])).ran.is_none());
}

#[test]
fn only_a_failure_in_a_file_that_began_after_the_groups_counts() {
    let check = |begun: &[&str], red: &str| {
        let records = Records::default();
        let mut early = started(&records);
        early.ended(1, &whole(&["b.py"], &[]));
        early.ended(2, &whole(&["d.py"], &[]));
        assert!(!dropped(&mut early, &ran(begun, &[])));
        let check = whole(&["a.py", "b.py", "c.py"], &[red]);
        found(early, check).ran.is_some()
    };
    assert!(check(&["a.py", "b.py"], "c.py"));
    // It ran while the last group did, at least in part.
    assert!(!check(&["a.py", "b.py"], "b.py"));
    assert!(!check(&["a.py", "b.py", "c.py"], "c.py"));
    // It could not be loaded, which was read before any file ran.
    assert!(!check(&["a.py"], "gone.py"));
}

#[test]
fn a_check_that_ended_before_it_was_read_again_counts_no_failure() {
    let records = Records::default();
    let mut early = started(&records);
    early.ended(1, &whole(&["b.py"], &[]));
    early.ended(2, &whole(&["d.py"], &[]));
    assert!(
        found(early, whole(&["a.py", "c.py"], &["c.py"]))
            .ran
            .is_none()
    );
}

#[test]
fn a_group_that_died_or_a_check_without_an_end_gives_nothing() {
    let records = Records::default();
    let mut early = started(&records);
    early.ended(1, &ran(&["b.py"], &[]));
    assert!(dropped(&mut early, &ran(&["a.py"], &[])));

    let mut early = started(&records);
    early.ended(1, &whole(&["b.py"], &[]));
    early.ended(2, &whole(&["d.py"], &[]));
    assert!(found(early, ran(&["a.py", "c.py"], &[])).ran.is_none());
}
