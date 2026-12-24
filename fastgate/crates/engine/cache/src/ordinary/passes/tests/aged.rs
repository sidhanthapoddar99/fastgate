//! The clean-up of the passes by their age.

use super::*;
use crate::ordinary::Aged;
use fastgate_base::fs::size;
use fastgate_base::fs::upkeep::How;
use std::time::{Instant, SystemTime};

const DAY: Duration = Duration::from_hours(24);

/// Makes the file at `path` so many days old.
fn age(path: &Path, days: u32) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - days * DAY).unwrap();
}

/// Stores a pass of `target` over files that no other one has, and gives where it lies.
fn pass(v: &Verdict, target: &str, days: u32) -> PathBuf {
    let inputs = v.inputs(&["a.rs"], &format!("{target} {days}"));
    let key = v.target_key(target, &[], &inputs);
    v.remember(&v.attempt(&key), &key, "a-run").unwrap();
    let path = v.fixture.store.entry(&key.selector);
    age(&path, days);
    path
}

fn clear(v: &Verdict, days: u32, how: How) -> Aged {
    let Fixture { home, project, .. } = &v.fixture;
    Results::clear_aged(home, project, days * DAY, how).unwrap()
}

#[test]
fn passes_go_by_age_but_the_newest_old_one_of_each_target_stays_while_it_can_answer() {
    let v = Verdict::new();
    let old = [("t", 8), ("t", 9), ("u", 29), ("u", 30), ("gone", 31)];
    let old = old.map(|(target, days)| pass(&v, target, days));
    let young = pass(&v, "t", 6);
    let there = || [0, 1, 2, 3, 4].map(|n: usize| old[n].exists());
    let Fixture { home, project, .. } = &v.fixture;
    crate::maintenance::trim_passes(home, project, u64::MAX).unwrap();

    let would = clear(&v, 7, How::Preview);
    let of = |at: &PathBuf| at.metadata().unwrap().len();
    let goes = [1, 3, 4].map(|n: usize| of(&old[n])).iter().sum();
    assert_eq!((would.bytes, there()), (goes, [true; 5]), "it only says so");
    let stopped = clear(&v, 7, How::Until(Instant::now()));
    assert!(stopped.unfinished && there() == [true; 5]);
    assert_eq!(clear(&v, 7, How::Whole), would);
    assert_eq!(there(), [true, false, true, false, false]);
    assert!(young.exists());
    let left: u64 = [&old[0], &old[2], &young]
        .map(|at| at.metadata().unwrap().len())
        .iter()
        .sum();
    let counted = size::fold(&old[0].with_file_name(".passes")).unwrap();
    assert_eq!(counted, Some(left), "the room for passes knows of it");
    assert_eq!(
        clear(&v, 7, How::Whole),
        Aged::default(),
        "nothing is left to do"
    );
}

/// An older pass of the target could answer again without it.
#[test]
fn no_age_takes_a_mark_away() {
    let v = Verdict::new();
    let key = v.key(&v.inputs(&["a.rs"], "red"));
    v.passes("red").fail(&key, None).unwrap();
    let folder = v.fixture.store.folder.clone();
    let marks = || {
        let beside = fs::read_dir(&folder)
            .unwrap()
            .chain(fs::read_dir(folder.join("marks")).unwrap());
        let files = beside.map(|entry| entry.unwrap().path());
        let marks = files.filter(|path| read::<String>(path).hint().is_some());
        marks.collect::<Vec<_>>()
    };
    assert!(
        marks().len() >= 2,
        "in its own folder, and beside the passes for fastgate 0.7"
    );
    marks().iter().for_each(|mark| age(mark, 30));
    let before = marks();
    assert_eq!(clear(&v, 1, How::Whole), Aged::default());
    assert_eq!(marks(), before);
}

#[test]
fn a_list_of_cases_stays_for_as_long_as_a_pass_that_needs_it_can_answer() {
    let v = Verdict::new();
    let names = |name: &str| {
        let names = crate::ordinary::CaseNames {
            passed: vec![name.to_owned()],
            skipped: Vec::new(),
        };
        let digest = v.fixture.store.keep_names(names).unwrap();
        v.fixture.store.folder.join(format!("names-{digest}.json"))
    };
    let (needed, old) = (names("needed"), names("old"));
    age(&needed, 29);
    age(&old, 31);
    clear(&v, 1, How::Whole);
    assert!(needed.exists() && !old.exists());
}
