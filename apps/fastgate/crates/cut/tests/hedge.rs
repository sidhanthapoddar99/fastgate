use fastgate_cut::{CaseSet, Current, Decision, Marks, SplitMix64, TargetIndex};

use crate::common::{Store, expiry, ones, synthetic};

#[test]
fn the_hedge_is_repeatable_and_only_samples_cut_cases_of_a_partial_run() {
    let fixture = synthetic::build(17);
    let index = TargetIndex::read(&fixture.seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    let decide = || {
        Decision::new(&index, Current::Sealed, &marks, &fixture.two)
            .expect("a decision")
            .decide_with_hedge(&mut Store::default(), &mut SplitMix64::new(81))
            .expect("a plan")
    };
    let first = decide();
    assert_eq!(first.hedge(), decide().hedge());
    assert!((80..120).contains(&first.hedge().count()));
    assert_eq!(first.cut().count() + first.run().count(), index.cases());
    for position in first.hedge().ones() {
        assert!(first.run().has(position));
        assert!(!first.cut().has(position));
        assert!(!first.dirty().has(position));
        assert!(!first.ok().has(position));
    }
    let passed = CaseSet::new(
        first
            .run()
            .ones()
            .map(|n| first.case_id(n).expect("a run case")),
    );
    assert!(first.credits_target(&passed).expect("complete pass"));
}

#[test]
fn an_all_hit_never_draws_for_the_hedge() {
    let column = fastgate_cut::TestsColumn::build(
        vec![crate::common::case(0, 0, &[], crate::common::FRESH)],
        &[],
    )
    .expect("a column");
    let seal = crate::common::seal(1, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    let plan = Decision::new(&index, Current::Sealed, &marks, &[])
        .expect("a decision")
        .decide_with_hedge(&mut Store::default(), &mut || panic!("all cut"))
        .expect("a plan");
    assert!(!plan.hedge().any());
    assert!(!plan.run().any());
    assert_eq!(ones(plan.cut()), [0]);
}
