//! A block ends the older passes once its attempt is gone, and says nothing before.

use super::*;
use crate::maintenance::trim_passes;
use crate::ordinary::counted::Record;
use std::sync::atomic::{AtomicBool, Ordering};

impl Verdict {
    /// The store as the next process opens it.
    fn anew(&self) -> Results {
        Results::open_verdict(&self.fixture.home, &self.fixture.project).unwrap()
    }

    /// Whether the next process, or one that only looks, finds a pass over the files of `failed` and
    /// may take it.
    fn answers(&self, failed: &VerdictKey) -> bool {
        let plan = Results::open_read_only(&self.fixture.home, &self.fixture.project).unwrap();
        // The plan looks first, because the other one turns what a killed run left into a mark.
        let [plan, run] = [plan, self.anew()].map(|store| {
            let passes = store.passes(&self.root, "a look");
            let mut key = failed.clone();
            passes.since_failure([&mut key], failed);
            let stamps = Stamps::default();
            let found = passes.look_up(&key, Within::Project, &stamps, SampleRate::NEVER);
            let Ok((attempt, Lookup::Hit(_))) = found.into_attempt() else {
                return false;
            };
            let taken = passes.accept(&attempt, keys(&key, failed), Within::Project, &stamps);
            assert!(taken.is_ok(), "{taken:?}");
            true
        });
        assert_eq!(plan, run, "a plan and a run differ");
        run
    }

    /// Stores a pass over the files of `failed` as a run does that begins now.
    fn green(&self, failed: &VerdictKey, run: &str) {
        let key = self.look(failed);
        self.store(&self.attempt(&key), keys(&key, failed), run)
            .unwrap();
    }

    fn block(&self, failed: &VerdictKey, run: &str) -> Block {
        self.passes(run).block(failed).expect("a block")
    }

    fn blocks(&self) -> usize {
        fs::read_dir(self.fixture.store.folder().join("blocks"))
            .unwrap()
            .count()
    }
}

#[test]
fn a_block_ends_the_older_passes_once_its_attempt_is_gone() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let other = v.key(&v.inputs(&["input"], "other"));
    let pass = |id| v.green(id, "before");
    pass(&failed);
    pass(&other);

    let block = v.block(&failed, "a run");
    assert!(v.answers(&failed), "the run is under way");
    block.lift();
    assert!(v.answers(&failed), "it ended green");
    assert_eq!(v.blocks(), 0);

    drop(v.block(&failed, "killed"));
    assert!(!v.answers(&failed), "it was killed");
    assert!(v.answers(&other), "the files were other ones");
    assert_eq!(v.blocks(), 0, "a mark stands in its place");
    pass(&failed);
    assert!(v.answers(&failed), "a pass from after it");
}

/// It saw a failure and has not written it down yet, or cannot.
#[test]
fn an_attempt_that_lets_go_of_its_block_ends_the_older_passes_while_it_lives() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    v.green(&failed, "before");
    let mut block = v.block(&failed, "a run");
    // Another process has it as a mark before the attempt comes to its own end.
    block.let_go();
    assert!(!v.answers(&failed));
    let attempt = v.passes("a run");
    assert!(attempt.failed_here(&failed), "red once in a run is red");
    attempt.fail(&failed, Some(block)).unwrap();
    assert!(!v.answers(&failed));
    assert_eq!(v.blocks(), 0);
}

/// The stop can come after the failure and before anything that holds it.
#[test]
fn an_attempt_that_is_stopped_ends_the_older_passes_only_after_a_failure() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    v.green(&failed, "before");
    v.block(&failed, "stopped").stopped();
    assert!(v.answers(&failed));
    let mut block = v.block(&failed, "red, then stopped");
    block.let_go();
    block.stopped();
    assert!(!v.answers(&failed));
}

#[test]
fn an_attempt_ends_its_own_block_and_nothing_of_another_one() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    v.green(&failed, "before");
    let green = v.block(&failed, "green");
    let twice = v.block(&failed, "green");
    let killed = v.block(&failed, "killed");
    assert_eq!(v.blocks(), 3);
    drop(killed);
    green.lift();
    twice.lift();
    assert!(!v.answers(&failed), "the other one was killed");

    v.green(&failed, "after");
    let green = v.block(&failed, "green");
    v.passes("red").fail(&failed, None).unwrap();
    green.lift();
    assert!(!v.answers(&failed), "the other one was red");
}

/// The run looked before the other one was killed, and ends green after it.
#[test]
fn a_run_under_way_stores_no_pass_over_files_whose_attempt_was_killed() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    for (run, why) in [("another", NotStored::Ended), ("after", NotStored::RedHere)] {
        let block = v.block(&failed, run);
        let key = v.look(&failed);
        let attempt = v.attempt(&key);
        let store = || v.store(&attempt, keys(&key, &failed), "after");
        drop(block);
        assert_eq!(store(), Err(why), "{run}");
        assert!(!v.answers(&failed), "{run}");
    }
}

/// The owner of a block may live as long as nobody can tell, and a store that is only read stays as
/// it is.
#[test]
fn only_a_block_that_an_attempt_left_becomes_a_mark() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let held = v.block(&failed, "a run");
    drop(v.block(&failed, "killed"));
    let (home, project) = (&v.fixture.home, &v.fixture.project);
    let mark = |store: Results| {
        let mut key = failed.clone();
        let passes = store.passes(&v.root, "a look");
        passes.since_failure([&mut key], &failed);
        key.selector
    };
    let seen = mark(Results::open_read_only(home, project).unwrap());
    assert_eq!(v.blocks(), 2, "a plan changes nothing");
    let marked = mark(v.anew());
    assert!(
        ![seen, failed.selector.clone()].contains(&marked),
        "{marked}"
    );
    assert_eq!(v.blocks(), 1);
    held.lift();
}

/// A run opened the store before the attempt was killed, so its pass rests on the block itself. The
/// failure after it is the newer one, although the mark of the block is written last.
#[test]
fn the_mark_of_a_left_block_brings_back_no_pass_that_a_later_failure_ended() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let block = v.block(&failed, "killed");
    v.look(&failed);
    drop(block);
    v.green(&failed, "between");
    assert_eq!(v.blocks(), 1, "nobody opened the store since then");
    v.passes("red").fail(&failed, None).unwrap();
    assert!(!v.answers(&failed));
}

/// A full store gives its oldest files away, and the marks beside the passes with them.
#[test]
fn a_clean_up_of_the_passes_brings_none_back() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let late = v.look(&failed);
    let attempt = v.attempt(&late);
    let ends: [&dyn Fn(); 3] = [
        &|| v.passes("red").fail(&failed, None).unwrap(),
        &|| v.fixture.store.end_all("t", "red").unwrap(),
        &|| {
            v.passes("a start")
                .start([], &failed, Within::Project)
                .unwrap()
        },
    ];
    for (nth, end) in ends.into_iter().enumerate() {
        end();
        trim_passes(&v.fixture.home, &v.fixture.project, 0).unwrap();
        let left = fs::read_dir(v.fixture.store.folder()).unwrap();
        let left = left.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        assert_eq!(left.filter(|name| name.starts_with("pass-")).count(), 0);
        let stored = v.store(&attempt, keys(&late, &failed), "late");
        assert_eq!(stored, Err(NotStored::Ended), "{nth}");
    }
}

/// An older version of fastgate writes and reads only the mark beside the passes.
#[test]
fn a_mark_of_an_older_version_counts_beside_one_of_this_one() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    v.passes("red").fail(&failed, None).unwrap();
    v.green(&failed, "between");
    assert!(v.answers(&failed));
    v.red_by_hand(&failed, "older");
    assert!(!v.answers(&failed));
    v.green(&failed, "after");
    assert!(v.answers(&failed));
}

#[test]
fn a_mark_goes_once_no_pass_and_no_attempt_from_before_it_is_left() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let marks = v.fixture.store.folder().join("marks");
    let there = || fs::read_dir(&marks).unwrap().count() - 1;
    let set = |path: PathBuf, days: u64| {
        let then = SystemTime::now() - Duration::from_hours(24 * days);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(then).unwrap();
    };
    let clean = || trim_passes(&v.fixture.home, &v.fixture.project, 0).unwrap();
    v.passes("red").fail(&failed, None).unwrap();
    let name = v.fixture.store.failure(&failed);
    let mark = marks.join(name.file_name().unwrap());
    let block = v.block(&failed, "long");
    let file = fs::read_dir(v.fixture.store.folder().join("blocks"));
    let file = file.unwrap().next().unwrap().unwrap().path();
    clean();
    assert_eq!(there(), 1, "a mark of today");
    set(mark.clone(), 32);
    clean();
    assert_eq!(there(), 1, "one look a day");
    set(marks.join(".last-look"), 2);
    set(file, 33);
    clean();
    assert_eq!(there(), 1, "an attempt from before it lives");
    block.lift();
    set(marks.join(".last-look"), 2);
    set(mark.clone(), 30);
    clean();
    assert_eq!(there(), 1, "a pass from before it could answer");
    set(marks.join(".last-look"), 2);
    set(mark, 32);
    clean();
    assert_eq!(
        there(),
        1,
        "one that nobody needs costs less than a new era"
    );
    for nth in 0..super::super::upkeep::MAY_STAY {
        fs::write(marks.join(format!("pass-{nth}.json")), "").unwrap();
        set(marks.join(format!("pass-{nth}.json")), 32);
    }
    set(marks.join(".last-look"), 2);
    let era = v.fixture.store.era();
    clean();
    assert_eq!(there(), 0);
    let now = v.fixture.store.begin_era();
    assert!(era.is_some() && now.is_some() && now != era);
}

/// A checkout that is gone leaves the record of each of its targets, which can be large.
#[test]
fn a_record_goes_once_its_pass_is_too_old_to_answer() {
    let v = Verdict::new();
    let (store, root) = (&v.fixture.store, v.fixture.root.path());
    v.passes("red")
        .fail(&v.key(&v.inputs(&["input"], "same")), None)
        .unwrap();
    let keep = |target: &str| {
        let kept = store.keep_counted((root, target), &Record::default(), || Some(()));
        kept.unwrap().unwrap();
    };
    let records = || {
        let files = fs::read_dir(store.folder()).unwrap();
        let files = files.map(|file| file.unwrap().path());
        let record = |path: &PathBuf| path.extension().is_some_and(|end| end == "json");
        let name = |path: &PathBuf| path.file_name().unwrap().to_str().unwrap().to_owned();
        let counted = files.filter(|path| record(path) && name(path).starts_with("counted-"));
        counted.collect::<Vec<_>>()
    };
    keep("gone");
    let gone = records().remove(0);
    let then = SystemTime::now() - Duration::from_hours(24 * 32);
    let file = fs::File::options().write(true).open(&gone).unwrap();
    file.set_modified(then).unwrap();
    keep("here");
    assert_eq!(records().len(), 2);
    trim_passes(&v.fixture.home, &v.fixture.project, 0).unwrap();
    assert!(!gone.exists() && records().len() == 1, "{:?}", records());
}

/// The file is there for a moment before its owner holds it. Whoever looks for the blocks that killed
/// runs left must not find it then, and neither must a run that takes a pass.
#[test]
fn nobody_takes_a_block_that_is_only_just_made_for_one_that_was_left() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    v.green(&failed, "before");
    let done = AtomicBool::new(false);
    let until_done = |look: &dyn Fn()| {
        while !done.load(Ordering::Relaxed) {
            look();
        }
    };
    let looks = || until_done(&|| assert!(v.answers(&failed)));
    let settles = || until_done(&|| v.anew().settle_blocks());
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(looks);
        }
        scope.spawn(settles);
        for _ in 0..5_000 {
            v.block(&failed, "a run").lift();
        }
        done.store(true, Ordering::Relaxed);
    });
    assert_eq!(v.look(&failed).selector, failed.selector, "no mark came");
}
