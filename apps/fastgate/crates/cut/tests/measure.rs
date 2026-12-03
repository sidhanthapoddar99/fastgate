use std::hint::black_box;
use std::time::{Duration, Instant};

use fastgate_cut::{
    Credit, Current, Decision, DirtyClass, Marks, Plan, Relook, SplitMix64, TargetIndex,
};
use fastgate_segment::Seal;

use crate::common::{expiry, synthetic};

struct NoCredit;

impl Relook for NoCredit {
    type Error = std::convert::Infallible;

    fn relook(&mut self, class: &DirtyClass<'_>) -> Result<Credit, Self::Error> {
        black_box(class);
        Ok(Credit::default())
    }
}

fn decide<'a>(index: &'a TargetIndex<'a>, marks: &Marks, changed: &[u32]) -> Plan<'a> {
    Decision::new(index, Current::Sealed, marks, changed)
        .expect("a decision")
        .decide_with_hedge(&mut NoCredit, &mut SplitMix64::new(81))
        .expect("a plan")
}

#[test]
fn a_synthetic_column_cuts_exactly_the_unaffected_cases_before_sampling() {
    let fixture = synthetic::build(17);
    let index = TargetIndex::read(&fixture.seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    let plan = Decision::new(&index, Current::Sealed, &marks, &fixture.two)
        .expect("a decision")
        .decide(&mut NoCredit)
        .expect("a plan");
    let target = fixture.seal.target(0).expect("a target");
    let mut dirty = std::collections::BTreeSet::new();
    for label in fixture.two {
        dirty.extend(target.postings(label).iter().map(u32::from));
    }
    assert_eq!(
        plan.run().ones().collect::<Vec<_>>(),
        dirty.into_iter().collect::<Vec<_>>()
    );
    assert!(plan.run().count() > 0 && plan.cut().count() > 9_900);
    assert_eq!(plan.cut().count() + plan.run().count(), synthetic::CASES);
}

/// Use an optimized build. The seal is already authenticated, and lookup replies model a miss.
#[test]
#[ignore = "release timing; the fixture models the in-memory decision"]
fn measure_ten_thousand_cached_cases() {
    let fixture = synthetic::build(17);
    let target = fixture.seal.target(0).expect("a target");
    let postings: usize = (0..target.lists())
        .map(|n| target.list(n).expect("a list").1.len())
        .sum();
    assert_eq!(postings, synthetic::CASES as usize * synthetic::ASKED);
    eprintln!(
        "{} cases, {} labels, {postings} postings",
        target.cases(),
        fixture.seal.labels()
    );
    compare(&fixture.seal, &[]);
    compare(&fixture.seal, &fixture.two);
}

fn compare(seal: &Seal, changed: &[u32]) {
    let index = TargetIndex::read(seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    let plan = decide(&index, &marks, changed);
    eprintln!(
        "{} changed: {} dirty, {} cut, {} run ({} hedge), {} class lookups",
        changed.len(),
        plan.dirty().count(),
        plan.cut().count(),
        plan.run().count(),
        plan.hedge().count(),
        plan.lookups(),
    );
    measure("decision", || {
        black_box(decide(&index, &marks, black_box(changed)));
    });
    measure("index read + decision", || {
        let index = TargetIndex::read(black_box(seal), 0).expect("an index");
        black_box(decide(&index, &marks, black_box(changed)));
    });
}

fn measure(name: &str, mut action: impl FnMut()) {
    const SAMPLES: usize = 200;
    for _ in 0..20 {
        action();
    }
    let mut times = [Duration::ZERO; SAMPLES];
    for time in &mut times {
        let start = Instant::now();
        action();
        *time = start.elapsed();
    }
    times.sort_unstable();
    let p50 = times[SAMPLES / 2].as_secs_f64() * 1e6;
    let p95 = times[SAMPLES * 95 / 100].as_secs_f64() * 1e6;
    eprintln!(
        "{name}: p50 {p50:.2} µs, p95 {p95:.2} µs, p50 {:.4} µs/case",
        p50 / f64::from(synthetic::CASES),
    );
}
