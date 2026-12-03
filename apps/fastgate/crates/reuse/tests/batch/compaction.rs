use super::claim;
use super::fixture::{Fixture, portable, shape, unit};
use fastgate_passes::{Batch, Maintenance, Miss as StoreMiss, Published};
use fastgate_reuse::{Lookup, Miss, Unit};
use fastgate_tree::{Ask, Coverage, Facts, Shape};
use std::time::SystemTime;

#[test]
fn a_compaction_interleaved_refusal_still_blocks_an_old_pass() {
    let fixture = Fixture::new();
    let facts = Facts::new();
    let unit = unit("interleaved", &facts);
    fixture.tree.write("input", b"same");
    fixture.tree.write("denied", b"denied");
    publish_sources(&fixture, &unit);
    claim(&fixture.validate(std::slice::from_ref(&unit)).units[0]);

    let failure_shape = shape([("denied".into(), Ask::READ)]);
    let refused = fixture.record(&failure_shape, &unit, portable()).key;
    let pending = fixture
        .store
        .begin(&unit.weak)
        .expect("begins before failure");
    fixture
        .store
        .refuse(&refused)
        .expect("durable refusal before publication");
    let merged = fixture
        .store
        .maintain(0, Maintenance::Apply, SystemTime::now())
        .unwrap();
    assert_eq!(merged.segments_removed, 8);
    publish_candidates(&fixture, &unit, 80, [failure_shape]);
    pending.end().unwrap();

    assert!(matches!(
        fixture.validate(&[unit]).units[0],
        Lookup::Miss(Miss::Store(StoreMiss::Refused))
    ));
}

fn publish_sources(fixture: &Fixture, unit: &Unit<'_>) {
    for group in 0..7 {
        let shapes = (group * 9..(group + 1) * 9)
            .map(|number| shape([(format!("missing-{number}"), Ask::EXISTS)]));
        publish_candidates(fixture, unit, (group + 1) * 10, shapes);
    }
    let input = shape([("input".into(), Ask::READ)]);
    let record = fixture.record(&input, unit, portable());
    let mut batch = Batch::new();
    batch.pass(record, &input, &Coverage::new()).unwrap();
    let attempt = fixture.store.begin(&unit.weak).unwrap();
    let published = fixture.store.publish(&batch, &[&attempt]).unwrap().unwrap();
    attempt.end().unwrap();
    rename_segment(fixture, &published, 90);
}

fn publish_candidates(
    fixture: &Fixture,
    unit: &Unit<'_>,
    time: u64,
    shapes: impl IntoIterator<Item = Shape>,
) {
    let mut batch = Batch::new();
    for shape in shapes {
        batch.shape(&unit.weak, &shape).unwrap();
    }
    let published = fixture.store.publish(&batch, &[]).unwrap().unwrap();
    rename_segment(fixture, &published, time);
}

fn rename_segment(fixture: &Fixture, published: &Published, time: u64) {
    let folder = fixture
        .store
        .path()
        .join(format!("gen-{}/seg", fixture.store.generation()));
    let (_, suffix) = published.name.split_once('-').unwrap();
    let name = format!("{time:020}-{suffix}");
    std::fs::rename(folder.join(&published.name), folder.join(name)).unwrap();
}
