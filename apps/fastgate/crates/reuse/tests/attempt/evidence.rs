use super::*;

#[test]
fn a_warm_attempt_restores_the_dated_read_and_enrols_a_changed_stamp() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"checked");
    let root = fixture.checkout.path();
    let stamp = || Pinned::pin(root).unwrap().stat(Path::new("input")).unwrap();

    let mut first_memo = Memo::new();
    let mut writer = fixture.writer();
    passing(&fixture, &mut writer, &weak, &mut first_memo);
    writer.publish().unwrap().unwrap();
    let before = stamp();
    let saved = *first_memo.get(&before).unwrap();

    let mut warm_memo = Memo::new();
    let writer = fixture.writer();
    let begin = |memo: &mut Memo| {
        writer
            .begin_dated(&weak, &fixture.roots, Enrolment::default(), memo)
            .unwrap()
    };
    begin(&mut warm_memo).end_retired_without_record().unwrap();
    let qualified = Pinned::pin(root)
        .unwrap()
        .file_system()
        .operational_reason()
        .is_none();
    let warm = warm_memo.get(&before).unwrap();
    assert_eq!(warm.digest(), saved.digest());
    assert_eq!(warm.made() == saved.made(), qualified);

    std::fs::write(root.join("input"), b"an edited input").unwrap();
    settled(&fixture.checkout, "input");
    let after = stamp();
    assert_ne!(before, after);
    let mut edited_memo = Memo::new();
    begin(&mut edited_memo)
        .end_retired_without_record()
        .unwrap();
    let current = edited_memo.get(&after).unwrap();
    assert_eq!(current.digest(), &Digest::of(b"an edited input").0);
    assert!(edited_memo.get(&before).is_none());
    assert!(saved.made().is_before(&current.made()));
}

#[test]
fn a_cold_success_teaches_the_shape_without_a_pass_or_seal() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"checked");
    let mut writer = fixture.writer();
    let mut memo = Memo::new();
    let attempt = writer
        .begin(
            &weak,
            &fixture.roots,
            Enrolment::default(),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    let walked = fixture.walk();
    let finished = attempt
        .prepare(
            complete(&walked, &Facts::new(), passed(&coverage())),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    assert!(matches!(
        writer.push(finished).unwrap(),
        Disposition::ShapeOnly(why) if why.contains("checkout/input")
    ));
    writer.publish().unwrap();
    assert_eq!(
        fixture.store.segments().unwrap().candidates(&weak).unwrap(),
        [walked.shape().digest()]
    );
    assert!(matches!(
        fixture.store.read_seal(&fixture.checkout).unwrap(),
        SealRead::Absent
    ));
    let mut writer = fixture.writer();
    let key = passing(&fixture, &mut writer, &weak, &mut memo);
    writer.publish().unwrap();
    assert!(matches!(
        fixture.store.segments().unwrap().pass(&key).unwrap(),
        Found::Pass(_)
    ));
}

#[test]
fn a_fresh_writer_enrols_the_known_candidate_before_the_second_run() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"checked");
    let mut first = fixture.writer();
    let mut memo = Memo::new();
    let attempt = first
        .begin(
            &weak,
            &fixture.roots,
            Enrolment::default(),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    let walked = fixture.walk();
    let finished = attempt
        .prepare(
            complete(&walked, &Facts::new(), passed(&coverage())),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    assert!(matches!(
        first.push(finished).unwrap(),
        Disposition::ShapeOnly(_)
    ));
    first.publish().unwrap();

    let second = fixture.writer();
    let mut fresh = Memo::new();
    let attempt = second
        .begin(
            &weak,
            &fixture.roots,
            Enrolment::default(),
            &mut fresh,
            &NoLease,
        )
        .unwrap();
    let stamp = Pinned::pin(fixture.checkout.path())
        .unwrap()
        .stat(Path::new("input"))
        .unwrap();
    assert!(
        fresh.get(&stamp).is_some(),
        "the stored candidate must be enrolled before launch"
    );
    let prepared = attempt
        .prepare(Outcome::Cancelled, &mut fresh, &NoLease)
        .unwrap();
    let mut second = second;
    second.push(prepared).unwrap();
    second.publish().unwrap();
}

#[test]
fn a_known_unchanged_host_setting_can_earn_a_pass() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"host setting");
    let coverage = Coverage::new();
    let facts = Facts::new();
    let run = || {
        let mut writer = fixture.writer();
        let mut memo = Memo::new();
        let attempt = fixture.begin(&writer, &weak, &mut memo);
        let walked = read_walk(&fixture.roots, "/proc/sys/vm/overcommit_memory".into());
        let complete = complete(&walked, &facts, passed(&coverage));
        let finished = attempt.prepare(complete, &mut memo, &NoLease).unwrap();
        let disposition = writer.push(finished).unwrap();
        writer.publish().unwrap();
        disposition
    };
    assert!(matches!(run(), Disposition::ShapeOnly(_)));
    let Disposition::Pass(key) = run() else {
        panic!("the candidate's unchanged host setting should earn a pass");
    };
    let store = fixture.store.segments().unwrap();
    let Found::Pass(pass) = store.pass(&key).unwrap() else {
        panic!("the credited pass should be stored");
    };
    assert!(!pass.record.lane.is_strict());
    let units = [fastgate_reuse::Unit {
        weak,
        facts: &facts,
    }];
    let batch = fastgate_reuse::validate_batch(
        &fixture.store,
        &fixture.checkout,
        &fixture.roots,
        &units,
        1,
    )
    .unwrap();
    assert!(matches!(&batch.units[0], fastgate_reuse::Lookup::Hit(hit) if hit.record.key == key));
}

#[test]
fn a_missing_witness_reports_a_recorder_fault_and_publishes_no_shape() {
    let fixture = Fixture::new();
    let writer = fixture.writer();
    let weak = Digest::of(b"checked");
    let mut memo = Memo::new();
    let attempt = fixture.begin(&writer, &weak, &mut memo);
    let walked = fixture.walk();
    let (facts, coverage) = (Facts::new(), coverage());
    let outcome = Outcome::Completed(Completed {
        walk: Ok(&walked),
        witness: &["often unrecorded".into()],
        facts: &facts,
        verdict: passed(&coverage),
        allow_old_external: false,
    });
    let Err(error) = attempt.prepare(outcome, &mut memo, &NoLease) else {
        panic!("wanted a witness fault")
    };
    assert_eq!(error.code.id, "FG6051");
    assert_eq!(error.code.exit.code(), 3);
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
    assert!(fixture.store.is_quarantined(&weak).unwrap());
    assert!(fixture.store.segments().unwrap().is_empty());
}

#[test]
fn enrolment_follows_permitted_links_without_reading_forbidden_targets() {
    let fixture = Fixture::new();
    let root = fixture.checkout.path();
    let names = ["permitted".into(), "forbidden".into()];
    let fake = root.join(".env.reuse-fixture");
    std::fs::write(&fake, b"fixture bytes").unwrap();
    std::os::unix::fs::symlink("input", root.join("permitted")).unwrap();
    std::os::unix::fs::symlink(&fake, root.join("forbidden")).unwrap();
    let enrolment = Enrolment {
        changed: &names,
        ..Enrolment::default()
    };
    let mut memo = Memo::new();
    fastgate_walk::enrol_reads(&fixture.roots, enrolment, &mut memo, &NoLease).unwrap();
    let input = Pinned::pin(root).unwrap().stat(Path::new("input")).unwrap();
    assert_eq!(memo.len(), 1);
    assert!(memo.get(&input).is_some());
}

#[test]
fn an_unread_coverage_label_cannot_publish_a_pass() {
    let fixture = Fixture::new();
    let writer = fixture.writer();
    let weak = Digest::of(b"checked");
    let mut memo = Memo::new();
    let attempt = fixture.begin(&writer, &weak, &mut memo);
    let mut extra = coverage();
    extra
        .cover(
            &Check::new("fixture", "check", "lint").unwrap(),
            Label::new(Root::Checkout, b"missing").unwrap(),
        )
        .unwrap();
    let walked = fixture.walk();
    let Err(error) = attempt.prepare(
        complete(&walked, &Facts::new(), passed(&extra)),
        &mut memo,
        &NoLease,
    ) else {
        panic!("wanted a coverage fault")
    };
    assert!(error.cause.contains("missing"));
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
    assert!(fixture.store.segments().unwrap().is_empty());
}

#[test]
fn callers_cannot_supply_a_checkout_binding_as_an_ordinary_fact() {
    let fixture = Fixture::new();
    let writer = fixture.writer();
    let weak = Digest::of(b"checked");
    let mut memo = Memo::new();
    let attempt = fixture.begin(&writer, &weak, &mut memo);
    let walked = fixture.walk();
    let mut facts = Facts::new();
    facts
        .insert("fastgate.checkout-binding", &fixture.checkout.identity())
        .unwrap();
    let coverage = Coverage::new();
    let outcome = complete(&walked, &facts, passed(&coverage));
    assert!(attempt.prepare(outcome, &mut memo, &NoLease).is_err());
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
    assert!(fixture.store.segments().unwrap().is_empty());
}

fn artifact_pass(store: &Store, fixture: &Fixture, weak: &Digest) -> (Digest, Digest) {
    let artifact = fixture.checkout.path().join("target");
    let output = artifact.join("generated");
    std::fs::create_dir(&artifact).unwrap();
    std::fs::write(&output, b"same bytes in both checkouts").unwrap();
    settled(&fixture.checkout, "");
    settled(&fixture.checkout, "target/generated");
    let roots = fixture
        .roots
        .clone()
        .with_artifacts("cargo", &artifact)
        .unwrap();
    let enrolment = Enrolment {
        launch: std::slice::from_ref(&output),
        ..Enrolment::default()
    };
    let mut writer = Writer::new(store, &fixture.checkout);
    let mut memo = Memo::new();
    let attempt = writer
        .begin(weak, &roots, enrolment, &mut memo, &NoLease)
        .unwrap();
    let walked = read_walk(&roots, output);
    let prepared = attempt
        .prepare(
            complete(&walked, &Facts::new(), passed(&Coverage::new())),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    let Disposition::Pass(key) = writer.push(prepared).unwrap() else {
        panic!("expected a pass")
    };
    writer.publish().unwrap();
    (walked.shape().digest(), key)
}

#[test]
fn identical_artifacts_without_a_producer_proof_stay_bound_to_their_checkouts() {
    let first = Fixture::new();
    let second = Fixture::new();
    let weak = Digest::of(b"cargo input");
    let (first_shape, first_key) = artifact_pass(&first.store, &first, &weak);
    let (second_shape, second_key) = artifact_pass(&first.store, &second, &weak);
    assert_eq!(first_shape, second_shape);
    assert_ne!(first_key, second_key);
    let view = first.store.segments().unwrap();
    assert!(matches!(view.pass(&first_key).unwrap(), Found::Pass(_)));
    assert!(matches!(view.pass(&second_key).unwrap(), Found::Pass(_)));
}
