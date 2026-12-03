use fastgate_cut::{CaseSet, Current, Decision, Inventory, Marks, TargetIndex, TestsColumn};
use fastgate_segment::Seal;

use crate::common::{FRESH, Store, case, expiry, id, ones, seal};

fn sealed_cases() -> Seal {
    let cases = vec![case(10, 0, &[], FRESH), case(20, 0, &[], None)];
    seal(1, &TestsColumn::build(cases, &[]).expect("a column"))
}

#[test]
fn a_refusal_follows_its_case_in_an_equal_sized_inventory() {
    let seal = sealed_cases();
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let current = Inventory::new([id(5), id(10)]).expect("an inventory");
    let mut marks = Marks::new(expiry());
    marks.refused = CaseSet::new([id(10)]);
    let plan = Decision::new(&index, Current::Listed(&current), &marks, &[])
        .expect("a decision")
        .decide(&mut Store::default())
        .expect("a plan");
    assert_eq!(ones(plan.run()), [0, 1]);
}

#[test]
fn a_foreign_case_cannot_complete_a_plan_for_an_equal_sized_inventory() {
    let seal = sealed_cases();
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    let plan = Decision::new(&index, Current::Sealed, &marks, &[])
        .expect("a decision")
        .decide(&mut Store::default())
        .expect("a plan");
    let foreign = Inventory::new([id(10), id(30)]).expect("another inventory");
    let passed = CaseSet::new(foreign.ids()[1..].iter().copied());
    assert!(plan.credits_target(&passed).is_err());
}

#[test]
fn a_foreign_case_cannot_select_a_case_in_an_equal_sized_inventory() {
    let seal = sealed_cases();
    let index = TargetIndex::read(&seal, 0).expect("an index");
    let marks = Marks::new(expiry());
    let foreign = Inventory::new([id(10), id(30)]).expect("another inventory");
    let selected = CaseSet::new(foreign.ids()[1..].iter().copied());
    let decision = Decision::new(&index, Current::Sealed, &marks, &[]).expect("a decision");
    assert!(decision.select(&selected).is_err());
}
