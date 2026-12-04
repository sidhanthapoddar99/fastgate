use super::*;
use fastgate_passes::Miss as StoreMiss;

#[test]
fn a_cargo_hit_retains_the_authenticated_answers_and_stamps_in_label_order() {
    let fixture = Fixture::new(["a/input", "b/input"].map(str::to_owned));
    fs::write(fixture.checkout.path().join("a/input"), b"first").unwrap();
    let key = fixture.publish("crate", true);
    let seal = fixture.seal_state();
    let facts = Facts::new();
    let units = [Unit {
        weak: weak("crate"),
        facts: &facts,
    }];
    let mut batch =
        validate_cargo_inputs(&fixture.store, &fixture.checkout, &fixture.roots, &units, 1)
            .unwrap();
    let admitted = hit(batch.units.remove(0));
    let inputs = admitted.inputs.expect("cargo input evidence");
    assert_eq!(admitted.record.key, key);
    assert_eq!(admitted.record.shape, inputs.shape.digest());
    assert!(!inputs.checkout_bound);
    assert_eq!(inputs.shape.label_count(), inputs.answers.len());
    assert_eq!(inputs.shape.label_count(), inputs.stamps.len());
    let root = Pinned::pin(fixture.checkout.path()).unwrap();
    let mut fold = Fold::portable(&inputs.shape);
    for id in inputs.shape.labels() {
        let label = inputs.shape.label(id);
        let path = PathBuf::from(OsString::from_vec(label.path()));
        let stamp = root.stat(&path).unwrap();
        assert_eq!(inputs.stamps[id.index()], Some(stamp), "{path:?}");
        let live = &inputs.answers[id.index()];
        assert_eq!(*live, answer(&stamp, &root.path().join(path)));
        fold.answer(id, live).unwrap();
    }
    assert_eq!(fold.root(&facts).unwrap(), admitted.record.answers);
    assert_eq!(fixture.seal_state(), seal);
    assert!(
        hit(fixture.validate(&["crate"], || {}).units.remove(0))
            .inputs
            .is_none()
    );
}

#[test]
fn a_refusal_after_cargo_lookup_still_blocks_the_answers() {
    let fixture = Fixture::new(["source".to_owned()]);
    let key = fixture.publish("crate", true);
    let other = fixture.reopen();
    let facts = Facts::new();
    let units = [Unit {
        weak: weak("crate"),
        facts: &facts,
    }];
    let batch = validate(
        &fixture.store,
        &fixture.checkout,
        &fixture.roots,
        &units,
        1,
        Purpose::CargoInputs,
        |step| {
            if matches!(step, Step::LookupsDone) {
                other.refuse(&key).unwrap();
            }
        },
    )
    .unwrap();
    assert!(matches!(
        &batch.units[0],
        Lookup::Miss(Miss::Store(StoreMiss::Refused))
    ));
}
