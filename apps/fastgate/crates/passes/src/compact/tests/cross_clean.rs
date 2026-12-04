use super::*;

#[test]
fn both_clean_histories_survive_compaction_with_separate_limits() {
    let fixture = Fixture::new();
    let (record, _) = pass(&fixture.store, 1, NOW);

    for _ in 0..8 {
        let (_, mut batch) = pass(&fixture.store, 1, NOW);
        let attempts: Vec<_> = (0..13)
            .map(|_| fixture.store.begin(&record.weak).unwrap())
            .collect();
        for attempt in &attempts {
            batch.cross_clean(attempt, &record.key).unwrap();
            batch.landing_clean(attempt, &record.key).unwrap();
        }
        let borrowed: Vec<_> = attempts.iter().collect();
        fixture.store.publish(&batch, &borrowed).unwrap().unwrap();
        for attempt in attempts {
            attempt.end().unwrap();
        }
    }

    assert_eq!(fixture.store.cross_clean_count(&record.weak).unwrap(), 100);
    assert_eq!(
        fixture.store.landing_clean_count(&record.weak).unwrap(),
        100
    );
    let outcome = fixture.maintain(Maintenance::Apply);
    assert_eq!(outcome.segments_written, 1);
    assert_eq!(outcome.segments_removed, 8);
    assert_eq!(fixture.store.cross_clean_count(&record.weak).unwrap(), 100);
    assert_eq!(
        fixture.store.landing_clean_count(&record.weak).unwrap(),
        100
    );
}

#[test]
fn clean_landing_history_requires_the_same_pass_and_a_completed_attempt() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let (record, mut batch) = pass(store, 1, NOW);
    let matching = store.begin(&record.weak).unwrap();
    let other = store.begin(&record.weak).unwrap();

    assert!(
        batch
            .landing_clean(&matching, &Digest::of(b"another key"))
            .is_err()
    );
    batch.landing_clean(&matching, &record.key).unwrap();
    batch.landing_clean(&matching, &record.key).unwrap();
    assert!(store.publish(&batch, &[&other]).is_err());
    store.publish(&batch, &[&matching]).unwrap().unwrap();
    assert_eq!(store.landing_clean_count(&record.weak).unwrap(), 0);

    let (_, mut cross) = pass(store, 1, NOW);
    cross.cross_clean(&other, &record.key).unwrap();
    store.publish(&cross, &[&other]).unwrap().unwrap();
    assert_eq!(store.cross_clean_count(&record.weak).unwrap(), 0);

    matching.end().unwrap();
    assert_eq!(store.landing_clean_count(&record.weak).unwrap(), 1);
    assert_eq!(store.cross_clean_count(&record.weak).unwrap(), 0);
    other.end().unwrap();
    assert_eq!(store.landing_clean_count(&record.weak).unwrap(), 1);
    assert_eq!(store.cross_clean_count(&record.weak).unwrap(), 1);
}

#[test]
fn a_landing_counter_has_the_lifetime_of_its_reset_recipe_and_generation() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let recipe = fastgate_tree::Recipe::new();
    let (mut record, _) = pass(store, 1, NOW);
    record.weak = store.weak_for_target("t", &recipe).unwrap();
    record.key = store.strong_key(&record.pass_digest());
    let mut batch = crate::Batch::new();
    batch
        .pass(record.clone(), &shape(1), &fastgate_tree::Coverage::new())
        .unwrap();
    let attempt = store.begin(&record.weak).unwrap();
    batch.landing_clean(&attempt, &record.key).unwrap();
    store.publish(&batch, &[&attempt]).unwrap().unwrap();
    attempt.end().unwrap();

    let old = store.segments().unwrap();
    assert_eq!(old.landing_clean_count(&record.weak).unwrap(), 1);
    store.reset_target("t").unwrap();
    let weak = store.weak_for_target("t", &recipe).unwrap();
    assert_ne!(weak, record.weak);
    assert_eq!(old.landing_clean_count(&weak).unwrap(), 0);
    store.reset().unwrap();
    assert!(old.landing_clean_count(&record.weak).is_err());

    let current = crate::Store::open_at(store.path(), store.signer.clone()).unwrap();
    assert_eq!(current.landing_clean_count(&record.weak).unwrap(), 0);
}

#[test]
fn the_cross_checkout_encoding_is_preserved_and_cannot_authenticate_as_landing() {
    use crate::segments::cross_clean::{Event, Kind};

    let fixture = Fixture::new();
    let store = &fixture.store;
    let (record, _) = pass(store, 1, NOW);
    let attempt = store.begin(&record.weak).unwrap();
    let generation = store.generation();
    let signer = store.signer();
    let event = Event {
        kind: Kind::CrossCheckout,
        weak: record.weak,
        pass: record.key,
        attempt: attempt.id().into(),
    };
    let original = Digest::of(
        &[
            &b"fastgate cross-checkout clean hedge v1\0"[..],
            &generation.to_le_bytes(),
            record.weak.as_bytes(),
        ]
        .concat(),
    );
    let cross = event.encode(signer, generation);
    assert_eq!(cross.kind, 5);
    assert_eq!(cross.key, original);
    assert!(
        Event::read(
            signer,
            Kind::CrossCheckout,
            generation,
            &original,
            &cross.bytes
        )
        .is_some()
    );
    let landing = Event::index(Kind::Landing, &record.weak, generation);
    assert_ne!(landing, original);
    assert!(Event::read(signer, Kind::Landing, generation, &landing, &cross.bytes).is_none());
    attempt.end().unwrap();
}
