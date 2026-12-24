//! A wrong pass costs its target every pass, and the second one its reuse.

use super::*;

#[test]
fn sampled_disagreement_disables_the_target_across_recipes() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let other = v.target_key("t", &["another recipe".into()], &inputs);
    for key in [&key, &other] {
        v.remember(&v.attempt(key), key, "first").unwrap();
    }
    let beside = v.target_key("beside", &[], &inputs);
    let bound = v.attempt(&beside);
    v.remember(&bound, &beside, "first").unwrap();
    let sampled = v.sample(&key, "first");
    assert!(v.enabled(&sampled, &key));

    v.disable();

    assert!(v.fixture.store.disabled("t").exists());
    v.assert_disabled(&key, &sampled);
    v.assert_disabled(&other, &sampled);
    assert!(v.enabled(&bound, &beside));
    assert!(v.fixture.store.entry(&beside.selector).exists());
}

#[test]
fn a_disable_refuses_an_in_flight_pass() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let other = v.target_key("t", &["another recipe".into()], &inputs);
    let in_flight = v.attempt(&key);
    v.remember(&v.attempt(&other), &other, "sampled").unwrap();
    v.sample(&other, "sampled");

    v.disable();

    assert!(!v.enabled(&in_flight, &key));
    assert_eq!(v.remember(&in_flight, &key, "in-flight"), Err(reuse_off()),);
    assert!(!v.fixture.store.entry(&key.selector).exists());
    assert!(matches!(v.decision(&key), Lookup::Disabled));
}

/// One red run can be a flaky test, so the first one costs the target only the passes it has.
#[test]
fn the_first_wrong_pass_deletes_them_all_and_the_second_turns_reuse_off_for_a_month() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let bound = v.attempt(&key);
    let distrust = |why: &str| v.fixture.store.take_back("t", disagreed(why));
    let keep = || {
        let look = v.look(&key);
        v.store(&v.attempt(&look), keys(&look, &key), "kept")
    };
    let found = || v.decision(&v.look(&key));

    keep().unwrap();
    assert_eq!(distrust("first"), Ok(Distrust::Dropped));
    assert!(matches!(found(), Lookup::Miss(_)));
    keep().unwrap();
    assert!(matches!(found(), Lookup::Hit(_)));

    // Passes whose files moved go too, and that says nothing against them.
    assert!(!v.fixture.store.files_move("t"));
    v.fixture.store.take_back("t", Why::Moved).unwrap();
    assert!(v.fixture.store.files_move("t"));
    assert!(matches!(found(), Lookup::Miss(_)));

    // A first time that is long ago is forgotten.
    let old = |path: PathBuf| {
        let month = std::time::Duration::from_secs(31 * 86_400);
        let file = fs::File::open(path).unwrap();
        file.set_modified(std::time::SystemTime::now() - month)
            .unwrap();
    };
    let disabled = v.fixture.store.disabled("t");
    let name = disabled.file_name().unwrap().to_str().unwrap();
    old(disabled.with_file_name(name.replace("disabled-", "doubted-")));
    assert_eq!(distrust("another first"), Ok(Distrust::Dropped));

    assert_eq!(distrust("second"), Ok(Distrust::Off));
    let marker: serde_json::Value = serde_json::from_slice(&fs::read(&disabled).unwrap()).unwrap();
    assert_eq!(
        marker,
        serde_json::json!({ "name": "t", "reason": "second" })
    );
    v.assert_disabled(&key, &bound);

    old(disabled);
    keep().unwrap();
    assert!(matches!(found(), Lookup::Hit(_)));
}

#[test]
fn a_run_from_before_a_pass_was_wrong_stores_none() {
    let v = Verdict::new();
    let key = v.key(&v.inputs(&["input"], "unchanged"));
    let bound = v.attempt(&key);
    let taken = v.fixture.store.take_back("t", disagreed("wrong"));
    assert_eq!(taken, Ok(Distrust::Dropped));
    assert_eq!(v.remember(&bound, &key, "late"), Err(NotStored::Ended));
}

#[test]
fn a_disable_while_inputs_are_checked_refuses_the_receipt() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    v.remember(&v.attempt(&key), &key, "first").unwrap();
    let sampled = v.sample(&key, "first");

    let raced = v.lookup_while_checking(&key, || {
        v.disable();
    });

    assert!(matches!(raced, Lookup::Disabled));
    v.assert_disabled(&key, &sampled);
}
