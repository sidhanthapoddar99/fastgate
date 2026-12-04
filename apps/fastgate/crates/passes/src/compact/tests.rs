mod cross_clean;
mod fixture;
mod limits;

use super::{Maintained, Maintenance, inventory, merge, try_lock};
use crate::{Found, Miss, PROJECT_CAP_BYTES, SealRead, Step};
use fastgate_tree::Digest;
use fixture::{Fixture, NOW, day, pass, shape};
use rustix::fs::FlockOperation;
use std::time::{Duration, Instant};

#[test]
fn pressure_keeps_unexpired_passes_and_compacts_without_reading_a_large_seal() {
    let fixture = Fixture::new();
    let old = fixture.publish(1, NOW - day(31));
    for index in 2..=super::SEGMENT_PRESSURE as u64 {
        fixture.publish(index, NOW);
    }
    let checkout = fixture.checkout("current");
    fixture.write_seal(&checkout, &old);
    let path = fixture.store.live.seals.join(&checkout.file_name());
    let seal = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    seal.set_len(9 << 20).unwrap();
    let outcome = fixture.maintain(Maintenance::SegmentPressure(
        Instant::now() + Duration::from_secs(1),
    ));
    assert_eq!(seal.metadata().unwrap().len(), 9 << 20);
    assert_eq!(outcome.segments_removed, 8);
    assert_eq!(outcome.segments_written, 1);
    assert!(matches!(
        fixture
            .store
            .segments()
            .unwrap()
            .pass_at(&old.key, NOW)
            .unwrap(),
        Found::Pass(_)
    ));
}

#[test]
fn a_merge_keeps_a_live_named_older_pass_and_reclaims_the_other_graphs() {
    let fixture = Fixture::new();
    let old = NOW - day(31);
    let a = fixture.publish(1, old);
    let b = fixture.publish(2, old);
    for n in 3..=8 {
        fixture.publish(n, old);
    }
    let checkout = fixture.checkout("current");
    fixture.write_seal(&checkout, &a);
    let before = fixture.store.bytes().unwrap();
    let preview = fixture.maintain(Maintenance::Preview);
    assert_eq!(fixture.store.bytes().unwrap(), before);
    let prune = fixture.maintain(Maintenance::Apply);
    assert_eq!(prune.segments_removed, 8);
    assert_eq!(prune.segments_written, 1);
    assert_eq!(
        prune.bytes_reclaimed,
        before - fixture.store.bytes().unwrap()
    );
    assert_eq!(prune.bytes_reclaimed, preview.bytes_reclaimed);
    let segments = fixture.store.segments().unwrap();
    assert!(matches!(
        segments.pass_at(&a.key, NOW).unwrap(),
        Found::Pass(_)
    ));
    assert!(segments.coverage(&a.coverage).unwrap().is_some());
    assert!(segments.shape(&a.shape).is_some());
    assert_eq!(
        segments.pass_at(&b.key, NOW).unwrap(),
        Found::Miss(Miss::Absent)
    );
    assert!(segments.shape(&b.shape).is_none());
}

#[test]
fn a_seal_never_renews_a_pass_beyond_the_stores_expiry() {
    let fixture = Fixture::new();
    let a = fixture.publish(1, NOW - day(61));
    for n in 2..=8 {
        fixture.publish(n, NOW - day(61));
    }
    let checkout = fixture.checkout("current");
    fixture.write_seal(&checkout, &a);
    let result = fixture.maintain(Maintenance::Apply);
    assert_eq!(result.segments_removed, 8);
    assert_eq!(result.segments_written, 0);
    assert!(fixture.store.segments().unwrap().is_empty());
}

#[test]
fn compaction_retains_a_failure_shape_and_refusal_without_its_pass() {
    let fixture = Fixture::new();
    let a = fixture.publish(1, NOW);
    let refused = fixture.publish(2, NOW);
    fixture.store.refuse(&refused.key).unwrap();
    let denied_shape = shape(9);
    let alternate = Digest::of(b"alternate refusal without a pass");
    fixture.store.refuse(&alternate).unwrap();
    let mut batch = crate::Batch::new();
    batch.shape(&a.weak, &denied_shape).unwrap();
    fixture.store.publish(&batch, &[]).unwrap().unwrap();
    for n in 3..=7 {
        fixture.publish(n, NOW);
    }
    let order = fixture
        .store
        .segments()
        .unwrap()
        .candidates(&a.weak)
        .unwrap();
    let result = fixture.maintain(Maintenance::Apply);
    let segments = fixture.store.segments().unwrap();
    assert_eq!(result.segments_removed, 8);
    assert!(fixture.store.is_refused(&alternate).unwrap());
    assert!(fixture.store.is_refused(&refused.key).unwrap());
    assert!(segments.shape(&denied_shape.digest()).is_some());
    assert_eq!(segments.candidates(&a.weak).unwrap(), order);
    assert_eq!(
        segments.pass_at(&refused.key, NOW).unwrap(),
        Found::Miss(Miss::Absent)
    );
}

#[test]
fn a_new_segment_survives_replacement_and_open_sources_stay_readable() {
    let fixture = Fixture::new();
    let old = fixture.publish_eight();
    let store = &fixture.store;
    let pinned = store.segments().unwrap();
    let mode = Maintenance::Apply;
    let group = inventory::list(store, mode).unwrap();
    let context = merge::Context {
        store,
        mode,
        now_ms: NOW,
        seals: &Default::default(),
    };
    let added = pass(store, 9, NOW).0;
    let mut output = Maintained::default();
    merge::run_stepped(
        &context,
        &group,
        PROJECT_CAP_BYTES,
        &mut output,
        &mut |step| {
            if step == Step::Flushed {
                fixture.publish(9, NOW);
                assert_eq!(
                    store.segments().unwrap().len(),
                    9,
                    "cut still names the old sources"
                );
            }
            if step == Step::Renamed {
                assert_eq!(
                    store.segments().unwrap().len(),
                    2,
                    "cut excludes retiring sources"
                );
            }
        },
    )
    .unwrap();
    let current = store.segments().unwrap();
    assert_eq!(current.len(), 2);
    assert!(matches!(
        current.pass_at(&added.key, NOW).unwrap(),
        Found::Pass(_)
    ));
    assert!(matches!(
        pinned.pass_at(&old.key, NOW).unwrap(),
        Found::Pass(_)
    ));
}

#[test]
fn a_busy_compactor_returns_without_waiting() {
    let fixture = Fixture::new();
    let _held = try_lock(
        &fixture.store.tree,
        FlockOperation::NonBlockingLockExclusive,
    )
    .unwrap()
    .unwrap();
    let start = Instant::now();
    assert!(fixture.maintain(Maintenance::Apply).busy);
    let elapsed = start.elapsed();
    eprintln!("busy compactor returned in {elapsed:?}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

#[test]
fn old_unnamed_passes_are_the_first_evicted_under_pressure() {
    let fixture = Fixture::new();
    let pinned = fixture.publish(1, NOW - day(8));
    let oldest = fixture.publish(2, NOW - day(7));
    for n in 3..8 {
        fixture.publish(n, NOW - day(9 - n));
    }
    let recent = fixture.publish(8, NOW);
    let checkout = fixture.checkout("current");
    fixture.write_seal(&checkout, &pinned);
    let budget = 38 << 10;
    let result = fixture
        .store
        .maintain(
            PROJECT_CAP_BYTES - budget,
            Maintenance::Apply,
            fixture::now(),
        )
        .unwrap();
    let retained = fixture.store.segments().unwrap();
    assert!(result.bytes_reclaimed > 0);
    assert!(fixture.store.bytes().unwrap() <= budget);
    assert_eq!(
        retained.pass_at(&oldest.key, NOW).unwrap(),
        Found::Miss(Miss::Absent)
    );
    assert!(matches!(
        retained.pass_at(&pinned.key, NOW).unwrap(),
        Found::Pass(_)
    ));
    assert!(matches!(
        retained.pass_at(&recent.key, NOW).unwrap(),
        Found::Pass(_)
    ));
}

#[test]
fn the_sweep_removes_an_old_a_gone_and_a_replaced_checkout_seal() {
    let fixture = Fixture::new();
    let pass = pass(&fixture.store, 1, NOW).0;
    let old = fixture.checkout("old");
    let gone = fixture.checkout("gone");
    let replaced = fixture.checkout("replaced");
    let current = fixture.checkout("current");
    for checkout in [&old, &gone, &replaced, &current] {
        fixture.write_seal(checkout, &pass);
    }
    let old_file = fixture
        .store
        .live
        .seals
        .open_file(&old.file_name())
        .unwrap()
        .unwrap();
    old_file
        .set_modified(fixture::now() - Duration::from_secs(day(15) / 1000))
        .unwrap();
    std::fs::remove_dir(gone.path()).unwrap();
    std::fs::rename(replaced.path(), replaced.path().with_extension("moved")).unwrap();
    std::fs::create_dir(replaced.path()).unwrap();
    assert_eq!(fixture.maintain(Maintenance::Apply).seals_removed, 3);
    for checkout in [&old, &gone, &replaced] {
        assert!(matches!(
            fixture.store.read_seal(checkout).unwrap(),
            SealRead::Absent
        ));
    }
    assert!(matches!(
        fixture.store.read_seal(&current).unwrap(),
        SealRead::Found(_)
    ));
}

#[test]
fn a_changed_compaction_cut_cannot_hide_sources() {
    let fixture = Fixture::new();
    fixture.publish_eight();
    fixture.maintain(Maintenance::Apply);
    let dir = &fixture.store.live.segments;
    let path = dir.join(super::transaction::CUT);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[8] = if bytes[8] == b'0' { b'1' } else { b'0' };
    std::fs::write(path, bytes).unwrap();
    assert!(fixture.store.segments().is_err());
    assert!(
        fixture
            .store
            .maintain(0, Maintenance::Apply, fixture::now())
            .is_err()
    );
}

#[test]
fn a_past_automatic_deadline_skips_sweeping_and_merging() {
    let fixture = Fixture::new();
    fixture.publish_eight();
    let old = fixture.store.bytes().unwrap();
    let automatic = fixture.maintain(Maintenance::Automatic(Instant::now()));
    assert_eq!(automatic.bytes_reclaimed, 0);
    assert_eq!(fixture.store.bytes().unwrap(), old);
    assert_eq!(fixture.store.segments().unwrap().len(), 8);
}

#[test]
fn an_interleaved_refusal_witness_keeps_its_rank_at_the_candidate_cutoff() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let weak = Digest::of(b"interleaved recipe");
    let denied = shape(70);
    store
        .refuse(&Digest::of(b"key named by the interleaved shape"))
        .unwrap();
    publish_at_rank(store, weak, 10, 0..63);
    publish_at_rank(store, weak, 30, 63..64);
    let mut expected = Vec::new();
    compact_test_group(store, |step| {
        if step == Step::Flushed {
            publish_at_rank(store, weak, 20, 70..71);
            expected = store.segments().unwrap().candidates(&weak).unwrap();
            assert_eq!(expected.len(), crate::MAX_CANDIDATES);
            assert_eq!(expected[1], denied.digest());
        }
    });
    assert_eq!(
        store.segments().unwrap().candidates(&weak).unwrap(),
        expected
    );

    // The first replacement is itself one of the next merge's sources.
    compact_test_group(store, |step| {
        if step == Step::Flushed {
            publish_at_rank(store, weak, 25, 71..72);
            expected = store.segments().unwrap().candidates(&weak).unwrap();
            assert_eq!(expected[2], denied.digest());
        }
    });
    assert_eq!(
        store.segments().unwrap().candidates(&weak).unwrap(),
        expected
    );
}

fn publish_at_rank(store: &crate::Store, weak: Digest, time: u64, shapes: std::ops::Range<u64>) {
    let mut batch = crate::Batch::new();
    for number in shapes {
        batch.shape(&weak, &shape(number)).unwrap();
    }
    let published = store.publish(&batch, &[]).unwrap().unwrap();
    let name = crate::disk::layout::segment_name(time, &published.id.0);
    let dir = &store.live.segments;
    std::fs::rename(dir.join(&published.name), dir.join(&name)).unwrap();
}

fn compact_test_group(store: &crate::Store, mut step: impl FnMut(Step)) {
    let mode = Maintenance::Apply;
    let group = inventory::list(store, mode).unwrap();
    let context = merge::Context {
        store,
        mode,
        now_ms: NOW,
        seals: &Default::default(),
    };
    merge::run_stepped(
        &context,
        &group,
        PROJECT_CAP_BYTES,
        &mut Maintained::default(),
        &mut step,
    )
    .unwrap();
}
