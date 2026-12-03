//! The decision: which cases are ok, dirty, cut and run, and when a dirty class is looked up again.

use fastgate_cut::{
    CaseSet, Current, Decision, Error, Inventory, Marks, Plan, TargetIndex, TestsColumn,
};

use crate::common::{self, FRESH, KEEP, NOW, Store, case, credit, expiry, id, ids, ones, row};

/// Decides with no marks over the seal's own inventory.
fn decide<'a>(index: &'a TargetIndex<'a>, changed: &[u32], store: &mut Store) -> Plan<'a> {
    let marks = Marks::new(expiry());
    Decision::new(index, Current::Sealed, &marks, changed)
        .expect("a decision")
        .decide(store)
        .expect("a plan")
}

/// Six cases: classes 0 and 1 share label 11, class 2 alone asked 13, class 3 asked nothing extra.
fn six_cases() -> TestsColumn {
    let cases = vec![
        case(0, 0, &[10, 11], FRESH),
        case(1, 0, &[11, 10], FRESH),
        case(2, 1, &[11, 12], FRESH),
        case(3, 1, &[12, 11], FRESH),
        case(4, 2, &[13], FRESH),
        case(5, 3, &[], FRESH),
    ];
    TestsColumn::build(cases, &[0, 1]).expect("a column")
}

#[test]
fn an_empty_change_set_still_runs_new_refused_pending_expired_and_sampled_cases() {
    let cases = (0..8)
        .map(|n| match n {
            4 => case(n, 0, &[2], Some(NOW - KEEP)),
            5 => case(n, 0, &[2], None),
            _ => case(n, 0, &[2], FRESH),
        })
        .collect();
    let column = TestsColumn::build(cases, &[0]).expect("a column");
    let seal = common::seal(4, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let listed = Inventory::new((0..8).map(id).chain([id(100)])).expect("an inventory");
    let mut marks = Marks::new(expiry());
    marks.refused = CaseSet::new([id(1)]);
    marks.pending = CaseSet::new([id(2)]);
    marks.sampled = CaseSet::new([id(3)]);
    let mut store = Store::default();
    let plan = Decision::new(&index, Current::Listed(&listed), &marks, &[])
        .expect("a decision")
        .decide(&mut store)
        .expect("a plan");
    assert_eq!(ones(plan.run()), [1, 2, 3, 4, 5, 8]);
    assert_eq!(ones(plan.cut()), [0, 6, 7]);
    assert_eq!(ones(plan.ok()), [0, 6, 7]);
    assert!(!plan.dirty().any());
    assert!(
        store.asked.is_empty(),
        "nothing dirty, so nothing looked up"
    );
}

#[test]
fn a_pass_from_the_future_reads_as_expired_and_runs() {
    let cases = vec![case(0, 0, &[], FRESH), case(1, 0, &[], Some(NOW + 1))];
    let column = TestsColumn::build(cases, &[]).expect("a column");
    let seal = common::seal(1, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let plan = decide(&index, &[], &mut Store::default());
    assert_eq!(ones(plan.cut()), [0]);
    assert_eq!(ones(plan.run()), [1]);
}

#[test]
fn a_changed_common_label_dirties_every_case() {
    let column = six_cases();
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let mut store = Store::default();
    let plan = decide(&index, &[1], &mut store);
    assert_eq!(ones(plan.dirty()), [0, 1, 2, 3, 4, 5]);
    assert_eq!(ones(plan.run()), [0, 1, 2, 3, 4, 5]);
    assert!(!plan.cut().any());
    let expected = vec![
        (row(0), ids(&[0, 1]), vec![1]),
        (row(1), ids(&[2, 3]), vec![1]),
        (row(2), ids(&[4]), vec![1]),
        (row(3), ids(&[5]), vec![1]),
    ];
    assert_eq!(store.asked, expected);
    assert_eq!(plan.lookups(), 4);
}

#[test]
fn two_changed_labels_dirty_exactly_the_union_of_their_postings() {
    let column = six_cases();
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let mut store = Store::default();
    let plan = decide(&index, &[13, 10, 15], &mut store);
    assert_eq!(ones(plan.dirty()), [0, 1, 4]);
    assert_eq!(ones(plan.run()), [0, 1, 4]);
    assert_eq!(ones(plan.cut()), [2, 3, 5]);
    let expected = vec![
        (row(0), ids(&[0, 1]), vec![10]),
        (row(2), ids(&[4]), vec![13]),
    ];
    assert_eq!(store.asked, expected);

    let plan = decide(&index, &[12, 11], &mut Store::default());
    assert_eq!(ones(plan.dirty()), [0, 1, 2, 3]);
    assert_eq!(ones(plan.cut()), [4, 5]);
}

#[test]
fn a_dirty_case_whose_class_pass_set_holds_it_moves_to_cut() {
    let cases = vec![
        case(0, 0, &[10], FRESH),
        case(1, 0, &[10], FRESH),
        case(2, 0, &[10], FRESH),
        case(3, 1, &[11], FRESH),
    ];
    let column = TestsColumn::build(cases, &[0]).expect("a column");
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let mut store = Store::default();
    store.credits.insert(row(0), credit(&[0, 1, 3], &[1]));
    let plan = decide(&index, &[10], &mut store);
    assert_eq!(ones(plan.dirty()), [0, 1, 2]);
    assert_eq!(
        ones(plan.relooked()),
        [0],
        "case 1 is blocked and case 2 is not in the set"
    );
    assert_eq!(ones(plan.cut()), [0, 3]);
    assert_eq!(ones(plan.run()), [1, 2]);
    assert_eq!(plan.lookups(), 1);
}

#[test]
fn a_dirty_case_that_is_not_ok_is_never_looked_up() {
    let cases = vec![
        case(0, 0, &[10], FRESH),
        case(1, 0, &[10], None),
        case(2, 1, &[10, 11], FRESH),
    ];
    let column = TestsColumn::build(cases, &[]).expect("a column");
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let mut marks = Marks::new(expiry());
    marks.refused = CaseSet::new([id(2)]);
    let mut store = Store::default();
    store.credits.insert(row(0), credit(&[0, 1], &[]));
    store.credits.insert(row(1), credit(&[2], &[]));
    let plan = Decision::new(&index, Current::Sealed, &marks, &[10])
        .expect("a decision")
        .decide(&mut store)
        .expect("a plan");
    assert_eq!(store.asked, vec![(row(0), ids(&[0]), vec![10])]);
    assert_eq!(ones(plan.cut()), [0]);
    assert_eq!(ones(plan.run()), [1, 2]);
}

#[test]
fn a_store_that_cannot_be_read_fails_the_decision() {
    let column = six_cases();
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    let mut store = Store {
        broken: true,
        ..Store::default()
    };
    let decision = Decision::new(&index, Current::Sealed, &marks, &[10]).expect("a decision");
    assert_eq!(
        decision.decide(&mut store).err(),
        Some("the store could not be read")
    );
}

#[test]
fn a_listed_inventory_keeps_each_case_s_own_postings() {
    let cases = (0..4).map(|n| case(n, n as u8, &[10 + n], FRESH)).collect();
    let column = TestsColumn::build(cases, &[]).expect("a column");
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let listed = Inventory::new([id(3), id(50), id(1)]).expect("an inventory");
    let marks = Marks::new(expiry());
    let mut store = Store::default();
    let plan = Decision::new(&index, Current::Listed(&listed), &marks, &[13, 10])
        .expect("a decision")
        .decide(&mut store)
        .expect("a plan");
    assert_eq!(listed.ids(), [id(1), id(3), id(50)]);
    assert_eq!(ones(plan.dirty()), [1]);
    assert_eq!(ones(plan.cut()), [0]);
    assert_eq!(ones(plan.run()), [1, 2]);
    assert_eq!(store.asked, vec![(row(3), ids(&[3]), vec![13])]);
}

#[test]
fn only_selected_cases_are_cut_or_run() {
    let column = six_cases();
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    let selected = CaseSet::new(ids(&[0, 2, 4]));
    let plan = Decision::new(&index, Current::Sealed, &marks, &[13])
        .expect("a decision")
        .select(&selected)
        .expect("a selection")
        .decide(&mut Store::default())
        .expect("a plan");
    assert_eq!(ones(plan.cut()), [0, 2]);
    assert_eq!(ones(plan.run()), [4]);
    assert!(
        !plan
            .credits_target(&CaseSet::new([id(4)]))
            .expect("same inventory")
    );
}

#[test]
fn marks_for_a_removed_case_leave_the_current_inventory_unchanged() {
    let column = six_cases();
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let mut marks = Marks::new(expiry());
    marks.refused = CaseSet::new([id(6)]);
    let plan = Decision::new(&index, Current::Sealed, &marks, &[])
        .expect("a decision")
        .decide(&mut Store::default())
        .expect("a plan");
    assert!(plan.credits_target(&CaseSet::default()).expect("all cut"));
}

#[test]
fn changed_labels_from_outside_the_seal_are_refused() {
    let column = six_cases();
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    assert!(matches!(
        Decision::new(&index, Current::Sealed, &marks, &[16]),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn an_empty_inventory_cannot_credit_a_target() {
    let column = TestsColumn::build(vec![], &[]).expect("a column");
    let seal = common::seal(1, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let plan = decide(&index, &[], &mut Store::default());
    assert!(
        !plan
            .credits_target(&CaseSet::default())
            .expect("same inventory")
    );
}

#[test]
fn a_target_is_credited_only_when_every_case_is_cut_or_passed_now() {
    let column = six_cases();
    let seal = common::seal(16, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let plan = decide(&index, &[13, 10], &mut Store::default());
    assert_eq!(ones(plan.run()), [0, 1, 4]);
    let passed = CaseSet::new(ids(&[0, 1]));
    assert!(!plan.credits_target(&passed).expect("same inventory"));
    let passed = CaseSet::new(ids(&[0, 1, 4]));
    assert!(plan.credits_target(&passed).expect("same inventory"));
    let passed = CaseSet::new(ids(&[0, 1, 4, 5]));
    assert!(
        matches!(plan.credits_target(&passed), Err(Error::Invalid(_))),
        "a cut case cannot have passed in this run"
    );
}
