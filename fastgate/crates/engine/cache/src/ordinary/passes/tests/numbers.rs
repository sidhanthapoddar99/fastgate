//! The number that a result bears which lies somewhere else than the passes.

use super::*;
use crate::maintenance::automatic::trim_passes;
use fastgate_base::fs::era;
use std::time::{Duration, SystemTime};

/// The number of a look at the files of `failed` now.
fn number(v: &Verdict, failed: &VerdictKey) -> Option<u64> {
    let store = &v.fixture.store;
    v.look(failed).marks_in(store.era().as_deref())
}

#[test]
fn whatever_ends_a_pass_makes_another_number() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let store = &v.fixture.store;
    type Way<'w> = (&'w str, &'w dyn Fn());
    let ways: [Way<'_>; 6] = [
        ("a failure", &|| v.passes("a").fail(&failed, None).unwrap()),
        ("one of fastgate 0.7", &|| v.red_by_hand(&failed, "old")),
        ("an end of all passes", &|| store.end_all("t", "b").unwrap()),
        ("a start", &|| {
            v.passes("c").start([], &failed, Within::Project).unwrap();
        }),
        ("a pass that was wrong", &|| {
            store.take_back("t", disagreed("wrong")).unwrap();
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
    assert_eq!(v.look(&failed).marks_in(None), None);
    fs::write(v.fixture.store.failure(&failed), "torn").unwrap();
    assert_eq!(number(&v, &failed), None);
}

/// An older version writes a mark beside the passes alone, where the clean-up for room comes by. A
/// result that lies elsewhere stays when all passes go, so without the mark it would answer again.
#[track_caller]
fn brings_back_no_number(clean_up: fn(&Verdict)) {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let mark = v.fixture.store.failure(&failed);
    let before = number(&v, &failed);
    type Way = fn(&Verdict, &VerdictKey);
    let ways: [(&str, bool, Way); 2] = [
        ("an older version", true, |v, failed| {
            v.red_by_hand(failed, "old");
        }),
        ("today", false, |v, failed| {
            v.passes("new").fail(failed, None).unwrap();
        }),
    ];
    for (what, stays, fail) in ways {
        fail(&v, &failed);
        let red = number(&v, &failed);
        assert_ne!(red, before);
        clean_up(&v);
        assert_eq!(mark.exists(), stays, "{what}");
        assert_eq!(number(&v, &failed), red, "{what}");
    }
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
