use super::*;

#[test]
fn clean_cross_history_survives_compaction_with_its_recipe() {
    let fixture = Fixture::new();
    let (record, _) = pass(&fixture.store, 1, NOW);

    for _ in 0..8 {
        let (_, mut batch) = pass(&fixture.store, 1, NOW);
        let attempts: Vec<_> = (0..13)
            .map(|_| fixture.store.begin(&record.weak).unwrap())
            .collect();
        for attempt in &attempts {
            batch.cross_clean(attempt, &record.key).unwrap();
        }
        let borrowed: Vec<_> = attempts.iter().collect();
        fixture.store.publish(&batch, &borrowed).unwrap().unwrap();
        for attempt in attempts {
            attempt.end().unwrap();
        }
    }

    assert_eq!(fixture.store.cross_clean_count(&record.weak).unwrap(), 100);
    let outcome = fixture.maintain(Maintenance::Apply);
    assert_eq!(outcome.segments_written, 1);
    assert_eq!(outcome.segments_removed, 8);
    assert_eq!(fixture.store.cross_clean_count(&record.weak).unwrap(), 100);
}
