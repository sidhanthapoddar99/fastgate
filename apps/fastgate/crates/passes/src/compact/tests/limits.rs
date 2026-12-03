use super::*;
use std::fs;

#[test]
fn pressure_uses_more_than_one_output_when_two_fit_the_shared_budget() {
    let fixture = Fixture::new();
    let passes: Vec<_> = (1..=4).map(|n| fixture.publish(n, NOW + n)).collect();
    let store = &fixture.store;
    let mode = Maintenance::Apply;
    let inputs = inventory::list(store, mode).unwrap();
    let one = inputs[0].bytes;
    assert!(inputs.iter().all(|input| input.bytes == one));
    let context = merge::Context {
        store,
        mode,
        now_ms: NOW + 5,
        seals: &Default::default(),
    };
    let mut out = Maintained::default();
    merge::under_pressure(&context, &inputs, 2 * one, one, &mut out).unwrap();
    let view = store.segments().unwrap();
    assert_eq!(view.len(), 2);
    assert_eq!(out.segments_written, 2);
    for (index, pass) in passes.iter().enumerate() {
        let result = view.pass_at(&pass.key, NOW + 5).unwrap();
        assert_eq!(matches!(result, Found::Pass(_)), index >= 2);
    }
}

#[test]
fn a_seal_is_stale_when_an_ancestor_is_replaced_with_a_file() {
    let fixture = Fixture::new();
    let parent = fixture.checkout("parent");
    let child = fixture.checkout("parent/child");
    fixture.write_seal(&child, &pass(&fixture.store, 1, NOW).0);
    fs::rename(parent.path(), parent.path().with_extension("moved")).unwrap();
    fs::write(parent.path(), b"regular file").unwrap();
    assert_eq!(fixture.maintain(Maintenance::Apply).seals_removed, 1);
    assert!(matches!(
        fixture.store.read_seal(&child).unwrap(),
        SealRead::Absent
    ));
}
