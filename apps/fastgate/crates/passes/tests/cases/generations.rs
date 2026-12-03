//! Generations: the pointer that names the live one, a reset that starts a new one, and a store
//! changed in part, which is refused rather than guessed at.

use crate::common::{Unit, hit, look_up, open, segment_files, store_dir};
use fastgate_passes::{Checkout, Found, Miss, SealRead};
use fastgate_segment::SealBuilder;

#[test]
fn a_new_store_starts_at_generation_one_with_every_folder() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let store = open(&dir);
    assert_eq!(store.generation(), 1);
    assert_eq!(
        std::fs::read_to_string(dir.join("generation")).expect("pointer"),
        "1\n"
    );
    for folder in ["seg", "seals", "refused", "quarantine", "pending"] {
        assert!(dir.join("gen-1").join(folder).is_dir(), "{folder}");
    }
    assert_eq!(
        open(&dir).generation(),
        1,
        "a second open makes nothing new"
    );
}

#[test]
fn a_reset_leaves_every_pass_mark_and_seal_behind() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let store = open(&dir);
    let (kept, refused) = (Unit::new(1, 0), Unit::new(2, 0));
    kept.publish(&store).expect("publish");
    store.refuse(&refused.key()).expect("refuse");
    let _running = store.begin(&kept.weak).expect("begin");
    let checkout = Checkout::of(place.path()).expect("checkout");
    let seal = SealBuilder::new(&checkout.identity(), b"")
        .finish()
        .expect("seal");
    store.write_seal(&checkout, seal).expect("seal");

    assert_eq!(store.reset().expect("reset"), 2);
    assert_eq!(store.live_generation().expect("pointer"), 2);
    let fresh = open(&dir);
    assert_eq!(fresh.generation(), 2);
    assert_eq!(look_up(&fresh, &kept.key()), Found::Miss(Miss::Absent));
    assert!(!fresh.is_refused(&refused.key()).expect("read"));
    assert!(fresh.attempts(&kept.weak).expect("read").is_resolved());
    assert!(matches!(
        fresh.read_seal(&checkout).expect("read"),
        SealRead::Absent
    ));
    refused.publish(&fresh).expect("publish");
    hit(look_up(&fresh, &refused.key()));
}

#[test]
fn a_writer_paused_across_a_reset_publishes_where_no_reader_looks() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let paused = open(&dir);
    let unit = Unit::new(3, 0);
    let attempt = paused
        .begin(&unit.weak)
        .expect("begin in the old generation");
    open(&dir).reset().expect("reset");
    paused
        .publish(&unit.batch(), &[&attempt])
        .expect("the old generation still takes a segment");
    attempt.end().expect("end in the old generation");
    assert_eq!(segment_files(&paused).len(), 1);
    assert_eq!(look_up(&open(&dir), &unit.key()), Found::Miss(Miss::Absent));
    assert_eq!(look_up(&paused, &unit.key()), Found::Miss(Miss::Reset));
}

#[test]
fn a_reset_that_died_before_raising_the_pointer_leaves_a_store_that_opens() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let unit = Unit::new(4, 0);
    unit.publish(&open(&dir)).expect("publish");
    // A reset killed after making its folder and before writing the pointer.
    std::fs::create_dir_all(dir.join("gen-2").join("seg")).expect("half a generation");
    let store = open(&dir);
    assert_eq!(store.generation(), 1);
    hit(look_up(&store, &unit.key()));
    assert_eq!(
        store.reset().expect("reset"),
        3,
        "the new generation is above every folder"
    );
    let fresh = open(&dir);
    assert_eq!(fresh.generation(), 3);
    assert_eq!(look_up(&fresh, &unit.key()), Found::Miss(Miss::Absent));
}

#[test]
fn a_lost_pointer_never_brings_an_old_generation_back() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let unit = Unit::new(5, 0);
    let store = open(&dir);
    store.reset().expect("reset");
    unit.publish(&open(&dir)).expect("publish");
    std::fs::remove_file(dir.join("generation")).expect("lose the pointer");
    let fresh = open(&dir);
    assert_eq!(fresh.generation(), 3);
    assert_eq!(look_up(&fresh, &unit.key()), Found::Miss(Miss::Absent));
}

#[test]
fn a_store_changed_in_part_is_refused_not_guessed() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    open(&dir);
    let pointer = dir.join("generation");
    for odd in ["", "one\n", "01\n", "1", "0\n", "7\n"] {
        std::fs::write(&pointer, odd).expect("pointer");
        let refused = fastgate_passes::Store::open_at(&dir, crate::common::key());
        let refused = refused.err().unwrap_or_else(|| panic!("{odd:?} was read"));
        assert_eq!(refused.code.id, "FG5021", "{odd:?}: {refused}");
    }
    std::fs::write(&pointer, "1\n").expect("pointer");
    std::fs::remove_dir(dir.join("gen-1").join("refused")).expect("lose the refusals");
    let refused = fastgate_passes::Store::open_at(&dir, crate::common::key());
    assert_eq!(refused.err().expect("refused").code.id, "FG5021");
    std::fs::create_dir(dir.join("gen-1").join("refused")).expect("refusals");
    std::fs::remove_dir_all(dir.join("gen-1").join("pending")).expect("lose the attempts");
    std::os::unix::fs::symlink(place.path(), dir.join("gen-1").join("pending")).expect("link");
    let refused = fastgate_passes::Store::open_at(&dir, crate::common::key());
    assert_eq!(refused.err().expect("refused").code.id, "FG5021");
}
