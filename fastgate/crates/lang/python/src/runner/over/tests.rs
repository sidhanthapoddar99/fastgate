use super::*;
use crate::records::FileRecord;
use std::time::{Duration, Instant};

/// A process with so many files in line that take 1 each, and `now` left of the one that runs.
fn left(waiting: usize, now: f64) -> Left {
    let waiting = vec![1.0; waiting];
    Left { now, waiting }
}

/// The number of files that another process takes of them when it needs `start`.
fn count(waiting: usize, now: f64, start: f64) -> Option<usize> {
    share(&left(waiting, now), start).map(|(count, _)| count)
}

#[test]
fn a_process_takes_so_many_files_that_both_end_together() {
    // 1 + 9 here and 1 + 9 there.
    assert_eq!(count(18, 1.0, 1.0), Some(9));
    // The file that runs is a long one, so all that wait go.
    assert_eq!(count(5, 20.0, 1.0), Some(5));
    // The new process ends as late as the old one would have.
    assert_eq!(count(1, 0.5, 1.0), None);
    assert_eq!(count(3, 0.1, 2.0), None);
    assert_eq!(count(0, 60.0, 1.0), None);
}

#[test]
fn files_go_only_when_that_saves_more_than_one_start() {
    let saves = |start| share(&left(4, 2.0), start).map(|(_, saves)| saves);
    assert_eq!(saves(0.5), Some(2.5));
    assert_eq!(saves(1.9), Some(2.0));
    assert_eq!(saves(2.0), None);
}

/// What a new process takes when there is a thread for it and no earlier run measured a start.
fn next(all: &mut [&mut Ran]) -> Option<(usize, Vec<String>)> {
    super::next(all, &Records::default(), &mut || true)
}

/// What the last run knew: these times, in milliseconds, and that a start costs half a second.
fn known(times: &[(&str, f64)]) -> Records {
    let file = |&(name, ms): &(&str, f64)| {
        let record = FileRecord {
            ms,
            ..FileRecord::default()
        };
        (name.to_owned(), record)
    };
    Records {
        start: 500.0,
        files: times.iter().map(file).collect(),
        ..Records::default()
    }
}

/// A process that runs the last file of `begun` for `ago` seconds. The others took one each.
fn running(claims: &std::path::Path, names: [&str; 4], begun: usize, ago: u64) -> Ran {
    let mut ran = Ran::default();
    ran.planned = names.map(str::to_owned).to_vec();
    ran.order = ran.planned[..begun].to_vec();
    let ended = ran.order.iter().take(begun.saturating_sub(1));
    ran.files = ended.map(|file| (file.clone(), 1000.0)).collect();
    ran.since = (begun > 0).then(|| Instant::now() - Duration::from_secs(ago));
    ran.claims = Some(claims.to_owned());
    ran
}

/// A process that has ended, after half a second beside its three files.
fn ended(claims: &std::path::Path) -> Ran {
    let mut ran = running(claims, ["a1", "a2", "a3", "a4"], 4, 9).whole();
    ran.ended.wall = Duration::from_millis(3500);
    ran
}

#[test]
fn the_last_files_of_the_process_with_the_most_left_are_taken_once() {
    let folders = [(); 3].map(|()| tempfile::tempdir().expect("a folder"));
    let [a, b, c] = folders.each_ref().map(tempfile::TempDir::path);
    let mut short = running(b, ["b1", "b2", "b3", "b4"], 3, 9);
    let mut long = running(c, ["c1", "c2", "c3", "c4"], 1, 9);
    assert_eq!(next(&mut [&mut short, &mut long]), None, "none has ended");
    let mut done = ended(a);
    let mut all = [&mut done, &mut short, &mut long];
    let all_three = ["c2", "c3", "c4"].map(str::to_owned).to_vec();
    assert_eq!(next(&mut all), Some((2, all_three)));
    assert!(long.waiting().is_empty());
    assert!(c.join("1").is_file());
    // The process was faster and has claimed `b4` itself, so it keeps it.
    std::fs::write(b.join("3"), "").expect("a claim");
    assert_eq!(next(&mut [&mut done, &mut short, &mut long]), None);
}

/// Threads that other work leaves can come before the first process of the target has ended.
#[test]
fn a_known_start_and_a_free_thread_are_enough() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut long = running(folder.path(), ["c1", "c2", "c3", "c4"], 2, 9);
    let mut take = |records: &Records, room| super::next(&mut [&mut long], records, &mut || room);
    let unknown = take(&Records::default(), true);
    assert_eq!(unknown, None, "nobody knows what a start costs");
    let records = known(&[("c3", 1000.0), ("c4", 1000.0)]);
    assert_eq!(take(&records, false), None, "there is no thread");
    let both = ["c3", "c4"].map(str::to_owned).to_vec();
    assert_eq!(take(&records, true), Some((0, both)));
}

/// The target ends with its longest file, so help for a shorter process saves nothing.
#[test]
fn only_the_process_that_would_end_last_gives_files_away() {
    let folders = [(); 2].map(|()| tempfile::tempdir().expect("a folder"));
    let [b, c] = folders.each_ref().map(tempfile::TempDir::path);
    let mut long = running(b, ["b1", "b2", "b3", "b4"], 4, 1);
    let mut short = running(c, ["c1", "c2", "c3", "c4"], 1, 1);
    let mut all = [&mut long, &mut short];
    let mut take = |records: &Records| super::next(&mut all, records, &mut || true);
    let times = [("c2", 3000.0), ("c3", 3000.0), ("c4", 3000.0)];
    let minute = [&[("b4", 60_000.0)][..], &times].concat();
    assert_eq!(take(&known(&minute)), None);
    let second = [&[("b4", 1500.0)][..], &times].concat();
    let (place, _) = take(&known(&second)).expect("the other one ends last now");
    assert_eq!(place, 1);
}

#[test]
fn nothing_is_taken_from_a_process_that_has_not_begun_or_that_is_over() {
    let folder = tempfile::tempdir().expect("a folder");
    let names = ["b1", "b2", "b3", "b4"];
    let mut done = ended(folder.path());
    let mut loads = running(folder.path(), names, 0, 60);
    assert_eq!(next(&mut [&mut done, &mut loads]), None);
    let mut died = running(folder.path(), names, 1, 60).whole();
    died.ended.wall = Duration::from_secs(60);
    assert_eq!(next(&mut [&mut done, &mut died]), None);
}

#[test]
fn a_file_that_no_process_ran_is_named() {
    let folder = tempfile::tempdir().expect("a folder");
    let names = ["a1", "a2", "a3", "a4"];
    let mut first = running(folder.path(), names, 2, 0);
    let done = |ran: Ran| (crate::process::Job::default(), ran);
    let said = |lost: &str| Some(format!("these test files did not run: {lost}"));
    let taken = first.give(2).expect("two files");
    assert_eq!(taken, ["a3", "a4"]);
    let mut all = vec![done(first)];
    assert_eq!(lost(&all), said("a3, a4"));
    let mut second = Ran::default();
    second.files.insert("a4".to_owned(), 1.0);
    all.push(done(second));
    assert_eq!(lost(&all), said("a3"));
    let mut third = Ran::default();
    third.order.push("a3".to_owned());
    all.push(done(third));
    assert_eq!(lost(&all), None);
    let mut many = Ran::default();
    many.planned = (0..8).map(|n| format!("b{n}")).collect();
    assert_eq!(lost(&[done(many)]), said("b0, b1, b2, b3, b4 and 3 more"));
}

#[test]
fn a_tied_process_without_claims_is_skipped_for_work_stealing() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut tied = running(folder.path(), ["t1", "t2", "t3", "t4"], 1, 60);
    tied.claims = None;
    let mut shareable = running(folder.path(), ["s1", "s2", "s3", "s4"], 1, 5);
    let times = [
        ("t2", 30_000.0),
        ("t3", 30_000.0),
        ("t4", 30_000.0),
        ("s2", 3_000.0),
        ("s3", 3_000.0),
        ("s4", 3_000.0),
    ];
    let mut all = [&mut tied, &mut shareable];
    let (place, files) = super::next(&mut all, &known(&times), &mut || true)
        .expect("skips tied process and takes from shareable");
    assert_eq!(place, 1);
    assert_eq!(files, ["s3", "s4"]);
}
