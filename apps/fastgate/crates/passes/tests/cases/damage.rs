//! Damage: a segment changed, cut short, written by another home or for another generation can
//! only cause a miss. It never gives another record and never stops a look-up of anything else.

use crate::common::{TestKey, Unit, folder, hit, look_up, open, store_dir};
use fastgate_passes::{Found, Miss, Store};
use std::path::Path;
use std::sync::Arc;

/// What a look-up of `unit` may find in a damaged store: nothing, or exactly its own pass.
fn only_its_own_pass_or_nothing(store: &Store, unit: &Unit, flipped: usize) {
    let view = store
        .segments()
        .expect("a damaged segment never stops the view");
    match view
        .pass_at(&unit.key(), 3_000)
        .expect("a damaged segment never stops a look-up")
    {
        Found::Pass(hit) => assert_eq!(hit.record, unit.record, "byte {flipped}"),
        Found::Miss(Miss::Absent | Miss::Damaged(_)) => {}
        Found::Miss(other) => panic!("byte {flipped}: {other}"),
    }
    let trees = view.candidates(&unit.weak).expect("candidates");
    assert!(
        trees.iter().all(|t| *t == unit.shape.digest()),
        "byte {flipped}"
    );
    if let Some(coverage) = view.coverage(&unit.record.coverage).expect("coverage") {
        assert_eq!(coverage, unit.coverage, "byte {flipped}");
    }
    if let Some(tree) = view.shape(&unit.shape.digest()) {
        assert_eq!(tree.digest(), unit.shape.digest(), "byte {flipped}");
    }
}

#[test]
fn a_flipped_bit_anywhere_in_a_segment_only_causes_a_miss() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let (damaged, intact) = (Unit::new(1, 0), Unit::new(2, 0));
    let name = damaged
        .publish(&store)
        .expect("publish")
        .expect("written")
        .name;
    intact.publish(&store).expect("publish");
    let path = folder(&store, "seg").join(&name);
    let original = std::fs::read(&path).expect("segment");
    let mut missed = 0;
    for at in (0..original.len()).step_by(61) {
        let mut bytes = original.clone();
        bytes[at] ^= 1 << (at % 8);
        std::fs::write(&path, &bytes).expect("damage");
        only_its_own_pass_or_nothing(&store, &damaged, at);
        hit(look_up(&store, &intact.key()));
        if !matches!(look_up(&store, &damaged.key()), Found::Pass(_)) {
            missed += 1;
        }
    }
    assert!(missed > 0, "no flipped bit was noticed");
}

#[test]
fn a_cut_short_or_foreign_file_is_left_out_and_named() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let (cut, intact) = (Unit::new(3, 0), Unit::new(4, 0));
    let name = cut.publish(&store).expect("publish").expect("written").name;
    intact.publish(&store).expect("publish");
    let seg = folder(&store, "seg");
    let bytes = std::fs::read(seg.join(&name)).expect("segment");
    std::fs::write(seg.join(&name), &bytes[..bytes.len() - 100]).expect("cut short");
    let fifo = "00000000000000000001-0123456789abcdef0123456789abcdef.seg";
    let fifo_mode = rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR;
    rustix::fs::mkfifoat(rustix::fs::CWD, seg.join(fifo), fifo_mode).expect("a pipe");
    std::fs::write(seg.join("notes.txt"), "not a segment").expect("junk");

    let view = store.segments().expect("view");
    let mut skipped: Vec<&str> = view.skipped().iter().map(|s| s.name.as_str()).collect();
    skipped.sort_unstable();
    assert_eq!(skipped, vec![fifo, name.as_str()]);
    assert_eq!(
        view.pass_at(&cut.key(), 3_000).expect("read"),
        Found::Miss(Miss::Absent)
    );
    hit(view.pass_at(&intact.key(), 3_000).expect("read"));
}

#[test]
fn a_segment_written_by_another_home_is_never_read() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let unit = Unit::new(5, 0);
    unit.publish(&open(&dir)).expect("publish");
    let other_home = Store::open_at(&dir, Arc::new(TestKey([8; 32]))).expect("open");
    let view = other_home.segments().expect("view");
    let found = view.pass_at(&unit.key(), 3_000).expect("read");
    assert!(matches!(found, Found::Miss(Miss::Damaged(_))), "{found:?}");
    assert!(view.candidates(&unit.weak).expect("read").is_empty());
    assert!(view.shape(&unit.shape.digest()).is_none());
    assert!(
        view.coverage(&unit.record.coverage)
            .expect("coverage")
            .is_none()
    );
}

#[test]
fn a_segment_truncated_after_open_only_costs_its_own_pass() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let (damaged, intact) = (Unit::new(7, 0), Unit::new(8, 0));
    let name = damaged
        .publish(&store)
        .expect("publish")
        .expect("written")
        .name;
    intact.publish(&store).expect("publish");
    let view = store.segments().expect("view");
    std::fs::write(folder(&store, "seg").join(&name), b"").expect("truncate");
    assert!(matches!(
        view.pass_at(&damaged.key(), 3_000).expect("look-up"),
        Found::Miss(Miss::Damaged(_))
    ));
    hit(view.pass_at(&intact.key(), 3_000).expect("look-up"));
}

#[test]
fn a_segment_copied_from_another_generation_is_left_out() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let unit = Unit::new(6, 0);
    let old = open(&dir);
    let name = unit.publish(&old).expect("publish").expect("written").name;
    old.reset().expect("reset");
    let fresh = open(&dir);
    copy(
        &folder(&old, "seg").join(&name),
        &folder(&fresh, "seg").join(&name),
    );
    let view = fresh.segments().expect("view");
    assert_eq!(view.skipped().len(), 1, "{:?}", view.skipped());
    assert!(view.skipped()[0].why.contains("generation 1"));
    assert_eq!(
        view.pass_at(&unit.key(), 3_000).expect("read"),
        Found::Miss(Miss::Absent)
    );
}

fn copy(from: &Path, to: &Path) {
    std::fs::copy(from, to).expect("copy");
}
