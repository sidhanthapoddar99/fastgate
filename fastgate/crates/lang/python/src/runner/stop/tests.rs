use super::*;
use crate::records::FileRecord;
use fastgate_run::{CaseResult, Reported};

/// Two groups that passed in the last run, and the folder that holds their files.
struct Last {
    records: Records,
    root: tempfile::TempDir,
    jobs: Vec<Job>,
}

impl Last {
    fn new() -> Self {
        let groups = [["a.py", "b.py", "c.py"], ["x.py", "y.py", "z.py"]]
            .map(|files| files.map(str::to_owned).to_vec())
            .to_vec();
        let root = tempfile::tempdir().expect("a folder");
        let mut records = Records::default();
        for name in groups.iter().flatten() {
            std::fs::write(root.path().join(name), "").expect("a file");
            let passed = FileRecord {
                passed: true,
                ..FileRecord::default()
            };
            records.files.insert(name.clone(), passed);
        }
        records.groups.clone_from(&groups);
        let mut jobs: Vec<_> = groups.into_iter().map(Job::only).collect();
        // The first group takes every file that no other has.
        jobs[0] = Job {
            others: jobs[1].mine.clone().expect("its files"),
            ..Job::default()
        };
        Self {
            records,
            root,
            jobs,
        }
    }

    fn proof(&self, split: bool) -> Proof<'_> {
        Proof {
            records: &self.records,
            root: self.root.path(),
            split,
            beside: None,
        }
    }

    fn stop(&self) -> Stop<'_> {
        Stop::new(&self.jobs, self.proof(true), true)
    }
}

/// A process in which the cases of `order` started, and those of `red` failed.
fn ran(order: &[&str], red: &[&str]) -> Ran {
    let mut ran = Ran::default();
    ran.order = order.iter().map(|&file| file.to_owned()).collect();
    for &file in red {
        let id = match order.contains(&file) {
            true => format!("{file} test"),
            false => file.to_owned(),
        };
        let row = CaseResult::new(CaseId(id), Reported::Failed, None);
        ran.failed.push((file.to_owned(), row));
    }
    ran
}

fn ends(files: &[&str]) -> Option<Vec<String>> {
    Some(files.iter().map(|&file| file.to_owned()).collect())
}

#[test]
fn a_certain_failure_ends_its_process_after_its_file_and_the_others_at_once() {
    let last = Last::new();
    let mut stop = last.stop();
    assert_eq!(stop.until(0, &ran(&["a.py"], &[])), None);
    assert_eq!(
        stop.until(1, &ran(&["x.py", "y.py"], &["y.py"])),
        ends(&["y.py"])
    );
    assert_eq!(stop.until(0, &ran(&["a.py", "b.py"], &["b.py"])), ends(&[]));
    // It has gone on to the next file before it was told.
    assert_eq!(
        stop.until(1, &ran(&["x.py", "y.py", "z.py"], &["y.py"])),
        ends(&[])
    );
    assert!(stop.ended(0, &ran(&["a.py"], &["b.py"]).whole()).is_none());
    // A file with many failures says no more than one with a few.
    stop.near = Duration::ZERO;
    assert_eq!(stop.until(1, &ran(&["x.py", "y.py"], &["y.py"])), ends(&[]));
    let first = stop.watched(&mut Vec::new()).stopped;
    assert_eq!(first, Some(CaseId("y.py test".to_owned())));
}

#[test]
fn a_failure_that_may_only_miss_an_earlier_file_ends_nothing() {
    let last = Last::new();
    let mut stop = last.stop();
    // It passed after `x.py`, and an unknown file has no past at all.
    assert_eq!(stop.until(1, &ran(&["y.py"], &["y.py"])), None);
    assert_eq!(stop.until(0, &ran(&["new.py"], &["new.py"])), None);
    assert_eq!(stop.watched(&mut Vec::new()).stopped, None);
    // With nothing beside it, each failure is its own.
    let one = [Job::default()];
    let mut stop = Stop::new(&one, last.proof(false), true);
    assert_eq!(
        stop.until(0, &ran(&["new.py"], &["new.py"])),
        ends(&["new.py"])
    );
}

#[test]
fn a_file_that_does_not_load_is_certain_when_the_files_before_it_were_there() {
    let last = Last::new();
    let mut stop = last.stop();
    assert_eq!(stop.until(0, &ran(&["a.py"], &["b.py"])), ends(&[]));
    std::fs::remove_file(last.root.path().join("a.py")).expect("a removed file");
    let mut stop = last.stop();
    assert_eq!(stop.until(0, &ran(&["c.py"], &["b.py"])), None);
}

#[test]
fn a_file_after_one_that_does_not_load_fails_for_certain_only_when_that_one_does() {
    let mut last = Last::new();
    let after = ran(&["a.py", "c.py"], &["b.py", "c.py"]);
    assert!(last.proof(true).holds(&last.jobs[0], &after, "c.py"));
    last.records.files.get_mut("b.py").expect("a record").passed = false;
    assert!(!last.proof(true).holds(&last.jobs[0], &after, "c.py"));
}

#[test]
fn a_run_ends_after_as_many_failures_as_the_project_says() {
    let last = Last::new();
    let mut stop = last.stop();
    let limited = |order: &[&str], red: &[&str]| {
        let mut ran = ran(order, red);
        ran.limit = Some(2);
        ran
    };
    assert_eq!(stop.until(0, &limited(&["a.py"], &["a.py"])), None);
    assert_eq!(stop.until(0, &limited(&["a.py"], &["a.py"])), None);
    assert_eq!(
        stop.until(1, &limited(&["x.py"], &["x.py"])),
        ends(&["x.py"])
    );
    assert_eq!(
        stop.until(0, &limited(&["a.py"], &["a.py"])),
        ends(&["a.py"])
    );
    let first = stop.watched(&mut Vec::new()).stopped;
    assert_eq!(first, Some(CaseId("a.py test".to_owned())));
}

#[test]
fn a_run_of_everything_never_ends_early() {
    let last = Last::new();
    let mut stop = Stop::new(&last.jobs, last.proof(true), false);
    assert_eq!(stop.until(0, &ran(&["a.py"], &["a.py"])), None);
    assert_eq!(stop.watched(&mut Vec::new()).stopped, None);
}

#[test]
fn what_did_not_run_or_is_not_certain_is_left() {
    let last = Last::new();
    let mut first = ran(&["a.py"], &["a.py"]).whole();
    first.unrun.push(CaseId("b.py test".to_owned()));
    let unsure = ran(&["z.py"], &["z.py"]).whole();
    let [one, two] = [&last.jobs[0], &last.jobs[1]].map(Job::clone);
    let done = vec![(one.clone(), first), (two, unsure)];
    let names = ["b.py test", "z.py test"].map(|name| CaseId(name.to_owned()));
    assert_eq!(left(last.proof(true), &done), Some(names.to_vec()));
    // A process that did not end properly may have left more than it said.
    let broken = vec![(one, ran(&["a.py"], &["a.py"]))];
    assert_eq!(left(last.proof(true), &broken), None);
}

#[test]
fn a_failure_beside_the_check_of_the_order_waits_for_the_second_look() {
    let last = Last::new();
    let mut stop = last.stop();
    // A file without a past starts the check where its group ended.
    let check = stop.ended(1, &ran(&["new.py"], &["new.py"]).whole());
    assert!(check.is_some());
    assert_eq!(stop.until(0, &ran(&["a.py"], &["a.py"])), None);
}
