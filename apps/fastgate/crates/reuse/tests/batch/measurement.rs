use super::claim;
use super::fixture::{Fixture, portable, shape, unit};
use fastgate_tree::{Ask, Facts};
use std::fs;
use std::time::Instant;

const FILES: usize = 20_000;
const WORKERS: usize = 8;

#[test]
#[ignore = "measures the warm all-hit path with 20,000 guarded file reads"]
fn warm_batch_with_twenty_thousand_file_reads() {
    let fixture = Fixture::new();
    let shape = shape((0..FILES).map(|i| (format!("source/{i:05}"), Ask::READ)));
    let source = fixture.tree.root.join("source");
    fs::create_dir(&source).expect("source directory");
    for i in 0..FILES {
        fs::write(source.join(format!("{i:05}")), b"content").expect("write input");
    }
    fixture.tree.settled_paths(&source);
    let facts = Facts::new();
    let unit = unit("measurement", &facts);
    let record = fixture.record(&shape, &unit, portable());
    fixture.publish(&shape, record);
    let units = &[unit];
    claim(&fixture.validate(units).units[0]);
    let parallelism = std::thread::available_parallelism().expect("available parallelism");
    for _ in 0..3 {
        let started = Instant::now();
        let batch = fixture.validate(units);
        let elapsed = started.elapsed();
        claim(&batch.units[0]);
        eprintln!(
            "warm validation: {} labels, {parallelism} available threads, {WORKERS} requested, {elapsed:?}, {:?}",
            shape.label_count(),
            batch.timing
        );
    }
}
