use super::*;
use fastgate_passes::Miss as StoreMiss;

#[test]
fn a_refusal_after_lookup_still_blocks_credit() {
    let fixture = Fixture::new(["source".to_owned()]);
    let key = fixture.publish("one", true);
    fixture.publish("two", true);
    let other = fixture.reopen();
    let batch = fixture.validate(&["one", "two"], || {
        other
            .refuse(&key)
            .expect("record refusal from another handle");
    });
    assert!(matches!(
        &batch.units[0],
        Lookup::Miss(Miss::Store(StoreMiss::Refused))
    ));
    assert!(matches!(&batch.units[1], Lookup::Hit(_)));
}

#[test]
fn an_attempt_opened_and_ended_after_lookup_still_blocks_credit() {
    let fixture = Fixture::new(["source".to_owned()]);
    fixture.publish("one", true);
    let other = fixture.reopen();
    let batch = fixture.validate(&["one"], || {
        other
            .begin(&weak("one"))
            .expect("begin")
            .end()
            .expect("end");
    });
    assert!(matches!(
        &batch.units[0],
        Lookup::Miss(Miss::Store(StoreMiss::Moved))
    ));
}

#[test]
fn a_failure_shape_published_after_loading_candidates_blocks_an_older_hit() {
    let fixture = Fixture::new(["common".into()]);
    fs::write(
        fixture.checkout.path().join("extra"),
        b"present from the start",
    )
    .unwrap();
    fixture.publish("one", true);
    let other = fixture.reopen();
    let (shape, refusal) = new_failure_shape(&fixture, &other);
    let batch = fixture.validate_at(&["one"], |step| {
        if matches!(step, Step::CandidatesLoaded) {
            publish_failure(&other, &shape, &refusal);
        }
    });
    assert!(matches!(
        &batch.units[0],
        Lookup::Miss(Miss::Store(StoreMiss::Moved))
    ));
}

fn new_failure_shape(fixture: &Fixture, store: &Store) -> (Shape, PassRecord) {
    let root = Pinned::pin(fixture.checkout.path()).unwrap();
    let mut builder = ShapeBuilder::new();
    for path in ["common", "extra"] {
        builder
            .ask(
                &Label::new(Root::Checkout, path.as_bytes()).unwrap(),
                Ask::READ,
            )
            .unwrap();
    }
    let shape = builder.finish().unwrap();
    let mut fold = Fold::portable(&shape);
    for id in shape.labels() {
        let path = PathBuf::from(OsString::from_vec(shape.label(id).path()));
        let stamp = root.stat(&path).unwrap();
        settle(&stamp);
        fold.answer(id, &answer(&stamp, &root.path().join(path)))
            .unwrap();
    }
    let failure = record(store, "one", &shape, &Coverage::new(), &mut fold, None);
    (shape, failure)
}

fn publish_failure(store: &Store, shape: &Shape, failure: &PassRecord) {
    let attempt = store.begin(&failure.weak).unwrap();
    store.refuse(&failure.key).unwrap();
    let mut records = Records::new();
    records.shape(&failure.weak, shape).unwrap();
    store.publish(&records, &[]).unwrap();
    attempt.end().unwrap();
}

#[test]
fn quarantining_a_candidate_less_recipe_still_reports_the_negative_mark() {
    let fixture = Fixture::new(["source".to_owned()]);
    fixture.publish("full", true);
    let other = fixture.reopen();
    let batch = fixture.validate(&["changed", "full"], || {
        other
            .quarantine(&weak("changed"), "a sample disagreed")
            .unwrap();
    });
    assert!(matches!(
        &batch.units[0],
        Lookup::Miss(Miss::Store(StoreMiss::Quarantined))
    ));
    assert!(matches!(&batch.units[1], Lookup::Hit(_)));
}
