//! The number that a result bears which lies somewhere else than the passes.

use super::*;
use crate::maintenance::automatic::trim_passes;
use fastgate_base::fs::era;
use fastgate_base::fs::upkeep::How;
use std::time::{Duration, Instant, SystemTime};

/// The number of a look at the files of `failed` now.
fn number(v: &Verdict, failed: &VerdictKey) -> Option<u64> {
    let store = &v.fixture.store;
    let taken_back = store.taken_back(&failed.target);
    let key = v.look(failed);
    key.marks_in(store.era().as_deref(), taken_back.as_deref())
}

#[test]
fn whatever_ends_a_pass_makes_another_number() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let store = &v.fixture.store;
    type Way<'w> = (&'w str, &'w dyn Fn());
    let ways: [Way<'_>; 8] = [
        ("a failure", &|| v.passes("a").fail(&failed, None).unwrap()),
        ("one of fastgate 0.7", &|| v.red_by_hand(&failed, "old")),
        ("an end of all passes", &|| store.end_all("t", "b").unwrap()),
        ("a start", &|| {
            v.passes("c").start([], &failed, Within::Project).unwrap();
        }),
        ("a pass that was wrong", &|| {
            store.take_back("t", disagreed("wrong")).unwrap();
        }),
        ("files that moved", &|| {
            store.take_back("t", Why::Moved).unwrap();
        }),
        ("files that moved once more", &|| {
            store.take_back("t", Why::Moved).unwrap();
        }),
        ("a failure that nothing could write", &|| {
            assert!(store.withdraw("t"));
        }),
    ];
    let mut seen = vec![number(&v, &failed).expect("a number")];
    for (what, end) in ways {
        end();
        let now = number(&v, &failed).expect("a number");
        assert!(!seen.contains(&now), "{what}");
        assert_eq!(number(&v, &failed), Some(now), "{what}: two looks");
        seen.push(now);
    }
}

/// Nobody knows then what it would be.
#[test]
fn a_mark_or_an_era_that_cannot_be_read_makes_no_number() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let key = v.look(&failed);
    assert!(key.marks_in(Some("era"), Some("")).is_some());
    assert_eq!(key.marks_in(None, Some("")), None);
    assert_eq!(key.marks_in(Some("era"), None), None);
    fs::write(v.fixture.store.failure(&failed), "torn").unwrap();
    assert_eq!(number(&v, &failed), None);
}

/// An older version writes a mark beside the passes alone, where the clean-up for room comes by. A
/// result that lies elsewhere stays when all passes go, so without the mark it would answer again. The
/// first look gives the mark a second place.
#[track_caller]
fn brings_back_no_number(clean_up: fn(&Verdict)) {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let mark = v.fixture.store.failure(&failed);
    let before = number(&v, &failed);
    v.red_by_hand(&failed, "old");
    clean_up(&v);
    assert!(mark.exists(), "nobody looked yet");
    let first = number(&v, &failed);
    type Way = fn(&Verdict, &VerdictKey);
    let ways: [(&str, Way); 3] = [
        ("an older version", |_, _| {}),
        ("one more of it", |v, failed| v.red_by_hand(failed, "older")),
        ("today", |v, failed| {
            v.passes("new").fail(failed, None).unwrap();
        }),
    ];
    let mut seen = vec![before];
    for (what, fail) in ways {
        fail(&v, &failed);
        let red = number(&v, &failed);
        assert!(red.is_some() && !seen.contains(&red), "{what}");
        seen.push(red);
        clean_up(&v);
        assert!(!mark.exists(), "{what}");
        assert_eq!(number(&v, &failed), red, "{what}");
    }
    assert_eq!(seen[1], first);
    // No result from before this one is young enough to answer.
    v.red_by_hand(&failed, "old");
    let then = SystemTime::now() - Duration::from_secs(32 * 86_400);
    let file = fs::File::options().write(true).open(&mark).unwrap();
    file.set_modified(then).unwrap();
    clean_up(&v);
    assert!(!mark.exists());
}

#[test]
fn a_clean_up_for_room_brings_back_no_number() {
    brings_back_no_number(|v| {
        // The marks are written by hand here, so the count does not know them.
        fs::write(v.fixture.store.folder().join(".passes.size"), "damaged").unwrap();
        trim_passes(&v.fixture.home, &v.fixture.project, 0).unwrap();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_clean_up_by_a_person_brings_back_no_number() {
    use crate::maintenance::{Policy, prune};
    brings_back_no_number(|v| {
        let none = Policy {
            max_pass_bytes: 0,
            max_trace_bytes: 0,
        };
        let project = Some(&v.fixture.project);
        assert!(
            !prune(&v.fixture.home, project, none, false)
                .unwrap()
                .is_empty()
        );
        let pruned = prune(&v.fixture.home, project, none, true).unwrap();
        assert!(pruned.values().all(|pruned| !pruned.busy));
    });
}

/// fastgate 0.7 deletes every pass of a target whose pass it found wrong, or whose files moved, and
/// writes one file beside them and no mark. That ends the results of this target alone, and a clean-up
/// of the passes later brings none of them back.
#[test]
fn an_older_version_that_takes_a_target_back_ends_its_results_and_no_others() {
    for kind in ["doubted-", "moved-"] {
        let v = Verdict::new();
        let inputs = v.inputs(&["input"], "same");
        let failed = v.key(&inputs);
        let beside = v.target_key("beside", &[], &inputs);
        let (first, others) = (number(&v, &failed), number(&v, &beside));
        let mut seen = vec![first];
        for time in ["once", "a month later"] {
            let old = |marker: &Path| {
                let name = marker.file_name().unwrap().to_str().unwrap();
                let file = marker.with_file_name(name.replace("disabled-", kind));
                fastgate_base::fs::atomic::write_unflushed(&file, b"").unwrap();
                Ok(())
            };
            v.fixture.store.delete_passes("t", old).unwrap();
            let now = number(&v, &failed);
            assert!(now.is_some() && !seen.contains(&now), "{kind} {time}");
            seen.push(now);
            let (home, project) = (&v.fixture.home, &v.fixture.project);
            trim_passes(home, project, 0).unwrap();
            let until = How::Until(Instant::now() + Duration::from_secs(60));
            Results::clear_aged(home, project, Duration::ZERO, until).unwrap();
            assert_eq!(number(&v, &failed), now, "{kind} {time}: after a clean-up");
        }
        assert_eq!(number(&v, &beside), others, "{kind}: another target");
    }
}

/// Such as after `fastgate projects remove`.
#[test]
fn a_store_that_is_made_anew_has_other_numbers() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let before = number(&v, &failed);
    let era = v.fixture.store.folder().join("era");
    era::end(&era).unwrap();
    era::begin(&era).unwrap();
    assert_ne!(number(&v, &failed), before);
}
