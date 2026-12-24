//! A store that takes no new file. No test can fill a disk, so a folder that nobody may write stands
//! for one here.

use super::*;
use crate::maintenance::{NOT_WRITTEN, disabled_reason, full};
use std::os::unix::fs::PermissionsExt;

/// Folders that take no new file and give none away until this is dropped.
struct Shut(Vec<PathBuf>);

impl Shut {
    fn new(v: &Verdict, names: &[&str]) -> Self {
        let folder = v.fixture.store.folder();
        let shut = Self(names.iter().map(|name| folder.join(name)).collect());
        shut.set(0o500);
        shut
    }

    fn set(&self, mode: u32) {
        for folder in &self.0 {
            fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        }
    }
}

impl Drop for Shut {
    fn drop(&mut self) {
        self.set(0o700);
    }
}

/// A pass over the files of the key, in a store as the next process opens it.
fn with_a_pass() -> (Verdict, VerdictKey) {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let key = v.look(&failed);
    v.store(&v.attempt(&key), keys(&key, &failed), "before")
        .unwrap();
    (v, failed)
}

fn anew(v: &Verdict) -> Results {
    Results::open_verdict(&v.fixture.home, &v.fixture.project).unwrap()
}

/// What the next process finds over the files of `failed`, and the key that it looked with.
fn found(v: &Verdict, failed: &VerdictKey) -> (Result<bool, String>, VerdictKey) {
    let store = anew(v);
    let passes = store.passes(&v.root, "a look");
    let mut key = failed.clone();
    passes.since_failure([&mut key], failed);
    let found = passes.look_up(&key, Within::Project, &Stamps::default(), SampleRate::NEVER);
    let hit = found
        .into_attempt()
        .and_then(|(_, found)| match found.refused() {
            Some(why) => Err(why.to_owned()),
            None => Ok(matches!(found, Lookup::Hit(_))),
        });
    (hit, key)
}

fn passes_left(v: &Verdict) -> usize {
    let known = record::owned(v.fixture.store.folder(), "t", &Default::default()).unwrap();
    known.into_values().filter(|own| *own).count()
}

#[test]
fn a_store_that_takes_no_block_answers_nothing_and_loses_the_passes_of_what_starts() {
    let (v, failed) = with_a_pass();
    let store = anew(&v);
    {
        let _shut = Shut::new(&v, &["blocks"]);
        assert_eq!(found(&v, &failed).0, Err(NO_BLOCKS.into()));
        assert_eq!(passes_left(&v), 1, "a look alone takes nothing away");
        assert!(store.passes(&v.root, "a run").block(&failed).is_none());
        assert_eq!(passes_left(&v), 0);
        assert_eq!(found(&v, &failed).0, Ok(false));
    }
    // Killed after that, the run said nothing more. The next one stores a pass again.
    let (hit, key) = found(&v, &failed);
    assert_eq!(hit, Ok(false));
    assert!(!v.fixture.store.disabled("t").exists());
    v.store(&v.attempt(&key), keys(&key, &failed), "after")
        .unwrap();
    assert_eq!(found(&v, &failed).0, Ok(true));
}

#[test]
fn a_failure_that_cannot_be_written_down_ends_the_older_passes_all_the_same() {
    let (v, failed) = with_a_pass();
    let red = v.passes("red");
    let late = v.look(&failed);
    let attempt = v.attempt(&late);
    {
        let block = red.block(&failed);
        assert!(block.is_some());
        let _shut = Shut::new(&v, &["marks"]);
        assert_eq!(red.fail(&failed, block), Ok(()));
        // The block counts for this version, and what an older one asks for says no too.
        assert_eq!(passes_left(&v), 0);
        let reason = disabled_reason(&v.fixture.store.disabled("t"));
        assert_eq!(reason.as_deref(), Some(NOT_WRITTEN));
        assert_eq!(found(&v, &failed).0, Err(NOT_WRITTEN.into()));
        assert!(v.store(&attempt, keys(&late, &failed), "late").is_err());
    }
    assert_eq!(found(&v, &failed).0, Ok(false));
    assert!(!v.fixture.store.disabled("t").exists());
    let stored = v.store(&attempt, keys(&late, &failed), "late");
    assert_eq!(stored, Err(NotStored::Ended));
}

/// Such as on a disk that had room for one file and not for the next one.
#[test]
fn a_failure_that_an_older_version_cannot_read_costs_the_target_its_passes() {
    let (v, failed) = with_a_pass();
    // A folder in the place of the mark beside the passes keeps that one from being written.
    let mark = v.fixture.store.failure(&failed);
    fs::create_dir(&mark).unwrap();
    assert_eq!(v.passes("red").fail(&failed, None), Ok(()));
    assert_eq!(passes_left(&v), 0);
    let marker = v.fixture.store.disabled("t");
    assert_eq!(disabled_reason(&marker).as_deref(), Some(NOT_WRITTEN));
    fs::remove_dir(&mark).unwrap();
    assert_eq!(found(&v, &failed).0, Ok(false));
    assert!(!marker.exists());
}

/// The text of the marker did not fit, so it is an empty file.
#[test]
fn an_empty_marker_says_the_same_and_goes_the_same_way() {
    let (v, failed) = with_a_pass();
    let marker = v.fixture.store.disabled("t");
    fs::write(&marker, "").unwrap();
    let plan = Results::open_read_only(&v.fixture.home, &v.fixture.project).unwrap();
    let mut key = failed.clone();
    plan.passes(&v.root, "a plan")
        .since_failure([&mut key], &failed);
    assert!(marker.exists(), "a plan changes nothing");
    let status = crate::maintenance::status(&v.fixture.home, None);
    #[cfg(target_os = "linux")]
    assert_eq!(status.unwrap()[0].disabled[0].reason, NOT_WRITTEN);
    #[cfg(not(target_os = "linux"))]
    assert!(status.is_err());
    // The pass is from before the failure, so it does not come back with the marker gone.
    assert_eq!(found(&v, &failed).0, Ok(false));
    assert!(!marker.exists());
    assert_eq!(passes_left(&v), 0);
}

#[test]
fn a_target_whose_passes_were_wrong_twice_keeps_its_marker_and_its_reason() {
    let (v, failed) = with_a_pass();
    v.disable();
    let marker = v.fixture.store.disabled("t");
    let before = fs::metadata(&marker).unwrap().modified().unwrap();
    {
        let _shut = Shut::new(&v, &["marks", "blocks"]);
        assert_eq!(v.passes("red").fail(&failed, None), Ok(()));
    }
    let _ = found(&v, &failed);
    let reason = disabled_reason(&marker);
    assert_eq!(reason.as_deref(), Some("the sampled run disagreed"));
    assert_eq!(fs::metadata(&marker).unwrap().modified().unwrap(), before);
}

#[test]
fn a_run_says_when_nothing_ends_an_older_pass() {
    let (v, failed) = with_a_pass();
    let _shut = Shut::new(&v, &["marks", "blocks", ""]);
    let run = v.passes("a run");
    assert!(run.block(&failed).is_none());
    assert_eq!(run.fail(&failed, None), Err(Outlives::NothingWorked));
    let all = v.fixture.store.end_all("t", "a run");
    assert_eq!(all, Err(Outlives::NothingWorked));
    assert_eq!(passes_left(&v), 1);
    // Nothing answers while that lasts.
    assert_eq!(found(&v, &failed).0, Err(NO_BLOCKS.into()));
}

/// Six runs come to their red end at once, two of them over the same files each time, on a disk that has
/// room for only some of what they write. Each one either ends the older pass or says that it could not.
#[test]
fn of_several_failures_at_once_each_ends_the_older_pass_or_says_that_it_could_not() {
    let mut seen = std::collections::BTreeSet::new();
    for (room, shut) in (0..24).flat_map(|room| [(room, &[][..]), (room, &[""])]) {
        let v = Verdict::new();
        let targets = ["a", "b", "c"].map(|target| {
            let failed = v.target_key(target, &[], &v.inputs(&[target], "same"));
            let key = v.look(&failed);
            v.store(&v.attempt(&key), keys(&key, &failed), "before")
                .unwrap();
            failed
        });
        let shut = Shut::new(&v, shut);
        let disk = full::Room::new(room.into());
        let together = std::sync::Barrier::new(2 * targets.len());
        let red = |failed: &VerdictKey, run: &str| {
            let store = anew(&v);
            let run = store.passes(&v.root, run);
            full::with(&disk, || {
                together.wait();
                let block = run.block(failed);
                let blocked = block.is_some();
                together.wait();
                (blocked, run.fail(failed, block))
            })
        };
        let ends = std::thread::scope(|scope| {
            let runs = targets.each_ref().map(|failed| {
                ["one", "two"].map(|run| {
                    let red = &red;
                    scope.spawn(move || red(failed, run))
                })
            });
            runs.map(|runs| runs.map(|run| run.join().unwrap()))
        });
        let nothing_shut = shut.0.is_empty();
        drop(shut);
        for (failed, ends) in targets.iter().zip(ends) {
            let answers = found(&v, failed).0 == Ok(true);
            let ended = ends
                .iter()
                .any(|(_, end)| *end != Err(Outlives::NothingWorked));
            assert!(!(answers && ended), "room for {room}: {ends:?}");
            // Deleting files works on every full disk.
            assert!(ended || !nothing_shut, "room for {room}: {ends:?}");
            seen.extend(ends.map(|(blocked, end)| (blocked, end == Err(Outlives::NothingWorked))));
        }
    }
    let all = [(false, false), (false, true), (true, false)];
    assert_eq!(seen, all.into(), "with a block, and whether nothing worked");
}

/// A folder that can be written and not read cannot be opened to wait for the disk.
#[test]
fn a_run_says_when_the_disk_did_not_confirm_a_failure() {
    let (v, failed) = with_a_pass();
    let shut = Shut::new(&v, &["marks"]);
    shut.set(0o300);
    let run = v.passes("a run");
    assert_eq!(run.fail(&failed, None), Err(Outlives::PowerCut));
    assert_eq!(
        v.fixture.store.end_all("t", "a run"),
        Err(Outlives::PowerCut)
    );
    drop(shut);
    assert_eq!(found(&v, &failed).0, Ok(false), "it counts all the same");
}

/// Not even an empty file fits, so nothing in the store tells of the failure once there is room again.
/// The green run looked before it and ends after it, also in a process of its own.
#[test]
fn a_run_under_way_stores_no_pass_after_a_failure_that_left_nothing_behind() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    for room in [
        "none",
        "until its block was made",
        "until its block was gone",
    ] {
        let key = v.look(&failed);
        let attempt = v.attempt(&key);
        let red = v.passes("red");
        match room {
            "none" => full::during(|| {
                assert!(red.block(&failed).is_none());
                assert_eq!(red.fail(&failed, None), Ok(()));
            }),
            "until its block was made" => {
                let block = red.block(&failed);
                assert!(block.is_some());
                full::during(|| assert_eq!(red.fail(&failed, block), Ok(())));
            }
            _ => {
                assert!(full::during(|| red.block(&failed)).is_none());
                assert_eq!(red.fail(&failed, None), Ok(()));
            }
        }
        assert!(!v.fixture.store.disabled("t").exists(), "{room}");
        let next = anew(&v);
        assert_eq!(found(&v, &failed).0, Ok(false), "{room}");
        let handed = Attempt::from_handoff(attempt.to_handoff(), &next);
        for attempt in [attempt, handed.expect("the same store")] {
            let stored = v.store(&attempt, keys(&key, &failed), "late");
            assert_eq!(stored, Err(NotStored::Ended), "{room}");
        }
        assert_eq!(found(&v, &failed).0, Ok(false), "{room}");
        let key = v.look(&failed);
        v.store(&v.attempt(&key), keys(&key, &failed), "after")
            .unwrap();
        assert_eq!(found(&v, &failed).0, Ok(true), "{room}");
    }
}

/// It could end no other run's pass, and none could end its own.
#[test]
fn a_run_that_began_without_room_stores_no_pass() {
    let (v, failed) = with_a_pass();
    let key = full::during(|| {
        v.passes("red").fail(&failed, None).unwrap();
        v.look(&failed)
    });
    let attempt = v.attempt(&key);
    let _ = found(&v, &failed);
    let stored = v.store(&attempt, keys(&key, &failed), "late");
    assert!(matches!(stored, Err(NotStored::Unwritten(_))), "{stored:?}");
}

/// The run that starts the target has the last word on its files, whatever becomes of it.
#[test]
fn a_start_that_cannot_be_written_down_takes_the_older_passes_away() {
    for within in [Within::Checkout, Within::Project] {
        let (v, failed) = with_a_pass();
        let mut key = v.look(&failed);
        let attempt = v.attempt(&key);
        let run = v.passes("a run");
        let started = full::during(|| run.start([&mut key], &failed, within));
        assert_eq!(started, Ok(()));
        assert_eq!(passes_left(&v), 0, "{within:?}");
        assert_eq!(found(&v, &failed).0, Ok(false), "{within:?}");
        let stored = v.store(&attempt, keys(&key, &failed), "late");
        assert_eq!(stored, Err(NotStored::Ended), "{within:?}");

        let (v, failed) = with_a_pass();
        let _shut = Shut::new(&v, &["marks", "blocks", ""]);
        let started = v.passes("a run").start([], &failed, within);
        assert_eq!(started, Err(Outlives::NothingWorked), "{within:?}");
    }
}
