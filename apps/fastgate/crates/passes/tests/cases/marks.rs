//! Refusals, quarantines and attempts, and the cut of the marks that proves nothing changed
//! between two moments.

use crate::common::{Unit, hit, look_up, open, store_dir};
use fastgate_passes::{Found, Miss};

#[test]
fn a_refusal_written_before_the_pass_wins() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(1, 0);
    assert!(store.refuse(&unit.key()).expect("refuse"));
    unit.publish(&store).expect("publish");
    assert_eq!(look_up(&store, &unit.key()), Found::Miss(Miss::Refused));
}

#[test]
fn a_refusal_written_after_the_pass_wins() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(2, 0);
    unit.publish(&store).expect("publish");
    hit(look_up(&store, &unit.key()));
    assert!(store.refuse(&unit.key()).expect("refuse"));
    assert!(!store.refuse(&unit.key()).expect("a second refusal stands"));
    assert_eq!(look_up(&store, &unit.key()), Found::Miss(Miss::Refused));
    let other = Unit::new(2, 1);
    other.publish(&store).expect("publish");
    hit(look_up(&store, &other.key()));
}

#[test]
fn a_quarantine_stops_every_key_of_its_recipe() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let (one, two) = (Unit::new(3, 0), Unit::new(3, 1));
    one.publish(&store).expect("publish");
    two.publish(&store).expect("publish");
    assert!(
        store
            .quarantine(&one.weak, "a sampled rerun disagreed")
            .expect("quarantine")
    );
    for unit in [&one, &two] {
        assert_eq!(look_up(&store, &unit.key()), Found::Miss(Miss::Quarantined));
    }
    let another = Unit::new(4, 0);
    another.publish(&store).expect("publish");
    hit(look_up(&store, &another.key()));
}

#[test]
fn a_begin_without_an_end_reads_as_unresolved() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(5, 0);
    let attempt = store.begin(&unit.weak).expect("begin");
    store.publish(&unit.batch(), &[&attempt]).expect("publish");
    assert_eq!(look_up(&store, &unit.key()), Found::Miss(Miss::Unresolved));
    assert_eq!(
        store.attempts(&unit.weak).expect("attempts").unresolved(),
        1
    );
    attempt.end().expect("end");
    hit(look_up(&store, &unit.key()));
    let attempts = store.attempts(&unit.weak).expect("attempts");
    assert!(attempts.is_resolved());
    assert_eq!(attempts.begun(), 1);
}

#[test]
fn a_failing_attempt_writes_its_refusal_before_its_end() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(6, 0);
    unit.publish(&store).expect("an earlier pass");
    let attempt = store.begin(&unit.weak).expect("begin");
    store.refuse(&unit.key()).expect("refuse");
    attempt.end().expect("end");
    assert_eq!(look_up(&store, &unit.key()), Found::Miss(Miss::Refused));
}

#[test]
fn a_refusal_made_between_the_cuts_fails_the_cut() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(7, 0);
    let (w, k) = (unit.weak, unit.key());
    let first = store.cut(&[w], &[]).expect("cut");
    let second = store.cut(&[w], &[k]).expect("cut");
    assert_eq!(first.admits(&second, &w, &k), Ok(()));
    store.refuse(&k).expect("refuse");
    let third = store.cut(&[w], &[k]).expect("cut");
    assert_eq!(first.admits(&third, &w, &k), Err(Miss::Refused));
}

#[test]
fn an_attempt_that_began_and_ended_between_the_cuts_fails_the_cut() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(8, 0);
    let (w, k) = (unit.weak, unit.key());
    let first = store.cut(&[w], &[]).expect("cut");
    store.begin(&w).expect("begin").end().expect("end");
    let second = store.cut(&[w], &[k]).expect("cut");
    assert_eq!(first.admits(&second, &w, &k), Err(Miss::Moved));
    let third = store.cut(&[w], &[k]).expect("cut");
    let fourth = store.cut(&[w], &[k]).expect("cut");
    assert_eq!(third.admits(&fourth, &w, &k), Ok(()));
}

#[test]
fn an_attempt_running_through_both_cuts_fails_the_cut() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(9, 0);
    let (w, k) = (unit.weak, unit.key());
    let attempt = store.begin(&w).expect("begin");
    let first = store.cut(&[w], &[]).expect("cut");
    let second = store.cut(&[w], &[k]).expect("cut");
    assert_eq!(first.admits(&second, &w, &k), Err(Miss::Unresolved));
    attempt.end().expect("end");
}

#[test]
fn a_quarantine_or_a_reset_between_the_cuts_fails_the_cut() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(10, 0);
    let (w, k) = (unit.weak, unit.key());
    let first = store.cut(&[w], &[]).expect("cut");
    store.quarantine(&w, "disagreed").expect("quarantine");
    let second = store.cut(&[w], &[k]).expect("cut");
    assert_eq!(first.admits(&second, &w, &k), Err(Miss::Quarantined));

    let other = Unit::new(11, 0);
    let first = store.cut(&[other.weak], &[]).expect("cut");
    store.reset().expect("reset");
    let second = store.cut(&[other.weak], &[other.key()]).expect("cut");
    assert_eq!(
        first.admits(&second, &other.weak, &other.key()),
        Err(Miss::Reset)
    );
}

#[test]
fn a_mark_on_one_unit_leaves_the_others_admitted() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let (a, b) = (Unit::new(12, 0), Unit::new(13, 0));
    let first = store.cut(&[a.weak, b.weak], &[]).expect("cut");
    store.refuse(&a.key()).expect("refuse");
    let _running = store.begin(&a.weak).expect("begin");
    let second = store
        .cut(&[a.weak, b.weak], &[a.key(), b.key()])
        .expect("cut");
    assert!(first.admits(&second, &a.weak, &a.key()).is_err());
    assert_eq!(first.admits(&second, &b.weak, &b.key()), Ok(()));
}

#[test]
fn a_unit_the_cuts_did_not_read_is_not_admitted() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(14, 0);
    let first = store.cut(&[unit.weak], &[]).expect("cut");
    let second = store.cut(&[unit.weak], &[]).expect("cut");
    let no_key = first.admits(&second, &unit.weak, &unit.key());
    assert_eq!(no_key, Err(Miss::Unread));
    let other = Unit::new(15, 0);
    let no_recipe = first.admits(&second, &other.weak, &unit.key());
    assert_eq!(no_recipe, Err(Miss::Unread));
}

#[test]
fn a_cut_from_another_store_cannot_hide_a_refusal() {
    let place = crate::common::temp();
    let store = open(&store_dir(&place.path().join("original")));
    let other = open(&store_dir(&place.path().join("another")));
    let unit = Unit::new(16, 0);
    let first = store.cut(&[unit.weak], &[]).expect("cut");
    store.refuse(&unit.key()).expect("refuse");
    let second = other.cut(&[unit.weak], &[unit.key()]).expect("cut");
    assert!(first.admits(&second, &unit.weak, &unit.key()).is_err());
}

#[test]
fn an_existing_non_file_cannot_be_confirmed_as_a_durable_refusal() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let key = Unit::new(17, 0).key();
    let mark = crate::common::folder(&store, "refused").join(key.to_string());
    std::fs::create_dir(mark).expect("a malformed mark");
    assert!(
        store.refuse(&key).is_err(),
        "a duplicate writer cannot sync the mark"
    );
}
