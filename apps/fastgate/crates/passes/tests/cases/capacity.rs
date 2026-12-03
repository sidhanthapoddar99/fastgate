use crate::common::{Unit, key, look_up, open, segment_files, snapshot, store_dir, temp};
use fastgate_home::{Home, Located, ProjectId, Source};
use fastgate_passes::{Found, MAX_SEGMENTS, Miss, PROJECT_CAP_BYTES, Step, Store};
use fastgate_tree::{Digest, Recipe, Value, pass_digest};

#[test]
fn sixty_four_segments_leave_no_room_for_another() {
    let place = temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(1, 0);
    for _ in 0..MAX_SEGMENTS {
        assert!(unit.publish(&store).unwrap().is_some());
    }
    assert!(Unit::new(2, 0).publish(&store).unwrap().is_none());
    assert_eq!(segment_files(&store).len(), MAX_SEGMENTS);
}

#[test]
fn the_last_open_slot_can_fill_while_another_writer_flushes() {
    let place = temp();
    let dir = store_dir(place.path());
    let store = open(&dir);
    let first = Unit::new(1, 0);
    for _ in 1..MAX_SEGMENTS {
        assert!(first.publish(&store).unwrap().is_some());
    }
    let late = Unit::new(2, 0);
    let pending = store.begin(&late.weak).unwrap();
    let published = store
        .publish_stepped(&late.batch(), &[&pending], &mut |step| {
            if step == Step::Flushed {
                assert!(first.publish(&open(&dir)).unwrap().is_some());
            }
        })
        .unwrap();
    pending.end().unwrap();
    assert!(published.is_none());
    assert_eq!(segment_files(&store).len(), MAX_SEGMENTS);
}

#[test]
fn a_segment_checks_its_projected_size_against_both_stores() {
    let place = temp();
    let store = open(&store_dir(place.path()));
    let bytes = store.bytes().unwrap();
    let unit = Unit::new(1, 0);
    let store = store.with_results_bytes(PROJECT_CAP_BYTES - bytes - 1);
    let attempt = store.begin(&unit.weak).unwrap();
    assert!(store.publish(&unit.batch(), &[&attempt]).unwrap().is_none());
    assert_eq!(store.bytes().unwrap(), bytes);
    assert!(segment_files(&store).is_empty());
    assert!(snapshot(store.path()).keys().all(|path| {
        !path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".fg-tmp-")
    }));
    attempt.end().unwrap();
}

#[test]
fn a_new_results_measurement_limits_an_attempt_already_in_progress() {
    let place = temp();
    let store = open(&store_dir(place.path())).with_results_bytes(0);
    let unit = Unit::new(1, 0);
    let attempt = store.begin(&unit.weak).unwrap();
    store.set_results_bytes(PROJECT_CAP_BYTES);
    assert!(store.publish(&unit.batch(), &[&attempt]).unwrap().is_none());
    assert!(segment_files(&store).is_empty());
    attempt.end().unwrap();
}

#[test]
fn reset_changes_only_the_selected_targets_new_keys() {
    let place = temp();
    let dir = store_dir(place.path());
    let store = open(&dir);
    let mut recipe = Recipe::new();
    recipe
        .set("unit", Value::Bytes(1u64.to_le_bytes().to_vec()))
        .unwrap();
    let unit = Unit::new(1, 0);
    assert_eq!(store.weak_for_target("tests", &recipe).unwrap(), unit.weak);
    unit.publish(&store).unwrap();
    store.refuse(&unit.key()).unwrap();
    store.reset_target("tests").unwrap();
    let reopened = open(&dir);
    let weak = reopened.weak_for_target("tests", &recipe).unwrap();
    assert_ne!(weak, unit.weak);
    assert_eq!(
        reopened.weak_for_target("other", &recipe).unwrap(),
        unit.weak
    );
    let new_key = reopened.strong_key(&pass_digest(&weak, &unit.record.answers));
    assert_eq!(look_up(&reopened, &unit.key()), Found::Miss(Miss::Refused));
    assert_eq!(look_up(&reopened, &new_key), Found::Miss(Miss::Absent));
    assert_eq!(segment_files(&reopened).len(), 1);
    reopened.reset_target("tests").unwrap();
    assert_ne!(reopened.weak_for_target("tests", &recipe).unwrap(), weak);
}

#[test]
fn reading_existing_tree_does_not_make_a_store_or_change_it() {
    let place = temp();
    let home = Home::open(&Located {
        path: place.path().join("home"),
        source: Source::Variable,
    })
    .unwrap();
    let project = ProjectId::explicit("existing").unwrap();
    let before = snapshot(home.root());
    assert!(
        Store::open_existing(&home, &project, || panic!("no signer needed"))
            .unwrap()
            .is_none()
    );
    assert_eq!(Store::existing_bytes(&home, &project).unwrap(), 0);
    assert_eq!(snapshot(home.root()), before);

    let store = Store::open(&home, &project, key()).unwrap();
    let before = snapshot(home.root());
    let reader = Store::open_existing(&home, &project, || Ok(key()))
        .unwrap()
        .unwrap();
    assert_eq!(reader.generation(), store.generation());
    assert_eq!(
        Store::existing_bytes(&home, &project).unwrap(),
        store.bytes().unwrap()
    );
    assert_eq!(
        reader.weak_for_target("tests", &Recipe::new()).unwrap(),
        Recipe::new().weak()
    );
    assert_eq!(snapshot(home.root()), before);
}

#[test]
fn a_malformed_reset_token_does_not_fall_back_to_the_old_key() {
    let place = temp();
    let store = open(&store_dir(place.path()));
    store.reset_target("tests").unwrap();
    let name = Digest::of(b"tests").to_string();
    std::fs::write(store.path().join("target-resets").join(name), [0]).unwrap();
    assert!(store.weak_for_target("tests", &Recipe::new()).is_err());
}
