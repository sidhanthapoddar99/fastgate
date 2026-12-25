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

/// The names of the failures that `stop` tells now.
fn told(stop: &mut Stop<'_>) -> Vec<String> {
    stop.told().into_iter().map(|row| row.id.0).collect()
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
    // The check of the project's own order may still start beside it and take the failure back.
    assert_eq!(told(&mut stop), [""; 0]);
    assert_eq!(stop.watched(&mut Vec::new()).stopped, None);
}

#[test]
fn a_certain_failure_is_told_once_and_while_its_process_runs() {
    let last = Last::new();
    let mut stop = last.stop();
    stop.until(1, &ran(&["y.py"], &["y.py"]));
    assert_eq!(told(&mut stop), [""; 0], "it may only miss `x.py`");
    let mut first = ran(&["a.py", "b.py"], &["b.py"]);
    stop.until(0, &first);
    assert_eq!(told(&mut stop), ["b.py test"]);
    // The file goes on for a while, and its next failure is as certain.
    let next = CaseResult::new(CaseId("b.py next".to_owned()), Reported::Failed, None);
    first.failed.push(("b.py".to_owned(), next));
    stop.until(0, &first);
    assert_eq!(told(&mut stop), ["b.py next"]);
    stop.ended(0, &first.whole());
    assert_eq!(told(&mut stop), [""; 0]);
}

#[test]
fn failures_below_the_projects_limit_wait_because_a_check_may_still_start() {
    let last = Last::new();
    let mut stop = last.stop();
    let mut one = ran(&["a.py"], &["a.py"]);
    one.limit = Some(2);
    stop.until(0, &one);
    assert_eq!(told(&mut stop), [""; 0]);
    let mut two = ran(&["x.py"], &["x.py"]);
    two.limit = Some(2);
    stop.until(1, &two);
    assert_eq!(told(&mut stop), ["a.py test", "x.py test"]);
}

#[test]
fn one_process_tells_each_failure_at_once_also_in_a_run_of_everything() {
    let last = Last::new();
    let one = [Job::default()];
    let mut stop = Stop::new(&one, last.proof(false), false);
    let new = ran(&["new.py", "a.py"], &["new.py"]);
    assert_eq!(stop.until(0, &new), None);
    assert_eq!(told(&mut stop), ["new.py test"]);
    assert_eq!(stop.watched(&mut Vec::new()).stopped, None);
}

#[test]
fn a_case_that_kills_its_process_is_told_while_the_others_run() {
    let last = Last::new();
    for stops in [true, false] {
        let mut stop = Stop::new(&last.jobs, last.proof(true), stops);
        assert!(stop.ended(1, &Ran::died_in("x.py", "test")).is_none());
        assert_eq!(told(&mut stop), ["x.py test"], "stops: {stops}");
    }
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

/// The run of `last` whose files may go to other processes.
fn gives(last: &Last, stops: bool) -> Stop<'_> {
    let mut jobs = last.jobs.clone();
    for (index, job) in jobs.iter_mut().enumerate() {
        (job.gives, job.stops, job.worker) = (true, stops, Some((index, 2)));
    }
    Stop::new(&jobs, last.proof(true), stops)
}

/// The first process has begun its first file and the second one has ended, red in `red`. Gives the
/// job that takes over.
fn takes(last: &Last, stop: &mut Stop<'_>, red: &[&str]) -> Option<Job> {
    let mut first = ran(&["a.py"], &[]);
    first.planned = ["a.py", "b.py", "c.py"].map(str::to_owned).to_vec();
    first.claims = Some(last.root.path().to_owned());
    first.since = Some(
        Instant::now()
            .checked_sub(Duration::from_secs(9))
            .expect("a time"),
    );
    let mut second = ran(&["x.py", "y.py", "z.py"], red).whole();
    second.files = second
        .order
        .iter()
        .map(|file| (file.clone(), 5.0))
        .collect();
    let full = stop.more(&mut [&mut first, &mut second], &mut || false);
    assert!(full.is_none(), "there is no thread for one more");
    assert_eq!(stop.ended(1, &second).is_some(), !red.is_empty());
    stop.more(&mut [&mut first, &mut second], &mut || true)
}

#[test]
fn files_that_go_to_another_process_are_its_own_and_take_the_free_place() {
    let mut last = Last::new();
    last.records = Records::default();
    let mut stop = gives(&last, true);
    let job = takes(&last, &mut stop, &[]).expect("a job");
    let files = ["b.py", "c.py"].map(str::to_owned).to_vec();
    assert_eq!(job.mine, Some(files.clone()));
    assert_eq!(
        (job.worker, job.gives, job.stops),
        (Some((1, 2)), true, true)
    );
    // The new process is a group as the others are, so the check starts beside it.
    assert!(stop.ended(0, &ran(&["a.py"], &["a.py"]).whole()).is_some());
    let jobs = stop.watched(&mut Vec::new()).jobs;
    assert_eq!((jobs.len(), &jobs[2]), (3, &job));
    // Were the first process to die, another would run what it still had, and not these files.
    assert!(jobs[0].takes("a.py") && jobs[0].takes("new.py"));
    assert!(files.iter().all(|file| !jobs[0].takes(file)));
}

/// A thread that other work of the run left, while both processes still run.
#[test]
fn a_process_beside_all_the_others_gets_a_place_of_its_own() {
    let mut last = Last::new();
    last.records.start = 500.0;
    let times = last.records.files.values_mut();
    times.for_each(|file| file.ms = 5000.0);
    let mut stop = gives(&last, true);
    let mut first = ran(&["a.py", "b.py"], &[]);
    first.planned = ["a.py", "b.py", "c.py"].map(str::to_owned).to_vec();
    first.claims = Some(last.root.path().to_owned());
    first.files = [("a.py".to_owned(), 5000.0)].into();
    let nine = Duration::from_secs(9);
    first.since = Some(Instant::now().checked_sub(nine).expect("a time"));
    let mut second = ran(&["x.py"], &[]);
    let job = stop.more(&mut [&mut first, &mut second], &mut || true);
    let job = job.expect("a job");
    assert_eq!(job.mine, Some(vec!["c.py".to_owned()]));
    assert_eq!(job.worker, Some((2, 3)));
}

#[test]
fn nothing_goes_to_another_process_beside_the_check_or_after_the_end_of_the_run() {
    let mut last = Last::new();
    last.records = Records::default();
    assert!(takes(&last, &mut gives(&last, false), &["y.py"]).is_none());
    let mut stop = gives(&last, true);
    stop.state.dies();
    let first = takes(&last, &mut stop, &[]);
    assert!(first.is_none());
    // Of a group whose files need each other none goes elsewhere.
    let mut stop = gives(&last, true);
    stop.jobs.iter_mut().for_each(|job| job.gives = false);
    assert!(takes(&last, &mut stop, &[]).is_none());
}
