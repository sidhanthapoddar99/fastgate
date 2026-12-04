use crate::common::{Unit, open, snapshot, store_dir};

#[test]
fn a_clean_cross_sample_counts_once_after_its_attempt_ends() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(1, 0);
    let attempt = store.begin(&unit.weak).unwrap();
    let mut batch = unit.batch();
    batch.cross_clean(&attempt, &unit.key()).unwrap();
    for _ in 0..2 {
        assert!(store.publish(&batch, &[&attempt]).unwrap().is_some());
    }

    assert_eq!(store.cross_clean_count(&unit.weak).unwrap(), 0);
    attempt.end().unwrap();
    let before = snapshot(store.path());
    assert_eq!(store.cross_clean_count(&unit.weak).unwrap(), 1);
    assert_eq!(store.cross_clean_count(&Unit::new(2, 0).weak).unwrap(), 0);
    assert_eq!(snapshot(store.path()), before);
}

#[test]
fn the_cross_clean_count_saturates_at_one_hundred() {
    let place = crate::common::temp();
    let path = store_dir(place.path());
    let store = open(&path);
    let unit = Unit::new(1, 0);
    let attempts: Vec<_> = (0..102).map(|_| store.begin(&unit.weak).unwrap()).collect();
    let mut batch = unit.batch();
    for attempt in &attempts {
        batch.cross_clean(attempt, &unit.key()).unwrap();
    }
    let borrowed: Vec<_> = attempts.iter().collect();
    assert!(store.publish(&batch, &borrowed).unwrap().is_some());
    for attempt in attempts {
        attempt.end().unwrap();
    }

    assert_eq!(store.cross_clean_count(&unit.weak).unwrap(), 100);
    store.reset().unwrap();
    assert!(store.cross_clean_count(&unit.weak).is_err());
    assert_eq!(open(&path).cross_clean_count(&unit.weak).unwrap(), 0);
}
