use super::*;

#[test]
fn runtime_cases_have_no_producer_and_only_credit_complete_local_passes() {
    let fixture = Fixture::new(["runtime-fixture".to_owned()]);
    let pass = fixture.publish_local_shape("runtime", &fixture.shape);
    let target = weak("runtime Rust target");
    let mut unproved = case(0, &pass, &fixture.shape, &[]);
    unproved.pass = None;
    unproved.cohort = Digest::default();
    let draft = CutTargetDraft {
        weak: target,
        common: Vec::new(),
        rebuild: Vec::new(),
        cases: vec![unproved, case(1, &pass, &fixture.shape, &[])],
    };
    write_column(&fixture, draft);

    let before = validate(&fixture, target, &pass);
    assert_eq!(
        assess(&fixture, target, &pass, true)
            .unwrap()
            .marks
            .refused
            .ids(),
        [CaseId([0; 32]), CaseId([1; 32])],
        "the fixture's operational lane is outside the landing allowlist",
    );
    assert_eq!(before.rebuild_answers(), None);
    assert_eq!(before.marks.refused.ids(), [CaseId([0; 32])]);
    assert!(before.changed.is_empty());
    assert!(
        validate_rust_cut(
            &fixture.store,
            &fixture.checkout,
            &fixture.roots,
            target,
            expiry(&pass, &pass),
            1,
            |unit| (unit == class(&pass)).then(Facts::new),
        )
        .unwrap()
        .is_none()
    );

    fs::write(fixture.checkout.path().join("runtime-fixture"), b"edit").unwrap();
    let after = validate(&fixture, target, &pass);
    let [label] = after.changed[..] else {
        panic!("the changed fixture needs a per-case posting");
    };
    assert!(matches!(
        after.target().unwrap().index().asked(label),
        Asked::Cases(_)
    ));

    let pending = fixture.store.begin(&target).unwrap();
    assert!(check(&fixture, target, &pass).is_none());
    pending.end().unwrap();

    let portable = fixture.publish_shape("portable runtime", true, &fixture.shape);
    write_column(
        &fixture,
        CutTargetDraft {
            weak: target,
            common: Vec::new(),
            rebuild: Vec::new(),
            cases: vec![case(2, &portable, &fixture.shape, &[])],
        },
    );
    assert_eq!(
        validate(&fixture, target, &portable).marks.refused.ids(),
        [CaseId([2; 32])],
    );
}

#[test]
fn restored_runtime_bytes_do_not_restore_the_prelaunch_revision() {
    let fixture = Fixture::new(["runtime-fixture".to_owned()]);
    let pass = fixture.publish_local_shape("runtime", &fixture.shape);
    let target = weak("runtime Rust target");
    write_column(
        &fixture,
        CutTargetDraft {
            weak: target,
            common: Vec::new(),
            rebuild: Vec::new(),
            cases: vec![case(1, &pass, &fixture.shape, &[])],
        },
    );
    let before = validate(&fixture, target, &pass);
    let path = fixture.checkout.path().join("runtime-fixture");
    let contents = fs::read(&path).unwrap();
    fs::write(&path, b"changed during Cargo").unwrap();
    fs::write(&path, contents).unwrap();
    let root = Pinned::pin(fixture.checkout.path()).unwrap();
    settle(&root.stat(Path::new("runtime-fixture")).unwrap());
    let after = validate(&fixture, target, &pass);
    assert!(
        after.changed.is_empty(),
        "the live content answer was restored"
    );

    let revision = |checked: &CheckedCut| checked.runtime_revisions().unwrap()[&class(&pass)];
    assert_ne!(revision(&before), revision(&after));
}

#[test]
fn a_producer_column_cannot_be_read_as_runtime_only() {
    let traced = RustColumn::new(None);
    assert!(check(&traced.fixture, traced.target, &traced.case).is_none());
}

fn write_column(fixture: &Fixture, draft: CutTargetDraft) {
    write(
        &fixture.store,
        &fixture.checkout,
        [],
        BTreeMap::from([(draft.weak, draft)]),
    )
    .unwrap();
}

fn validate(fixture: &Fixture, target: Digest, pass: &PassRecord) -> CheckedCut {
    check(fixture, target, pass).unwrap()
}

fn check(fixture: &Fixture, target: Digest, pass: &PassRecord) -> Option<CheckedCut> {
    assess(fixture, target, pass, false)
}

fn assess(
    fixture: &Fixture,
    target: Digest,
    pass: &PassRecord,
    landing: bool,
) -> Option<CheckedCut> {
    validate_runtime_rust_cut(
        &fixture.store,
        &fixture.checkout,
        &fixture.roots,
        target,
        (expiry(pass, pass), landing),
        1,
        |unit| (unit == class(pass)).then(Facts::new),
    )
    .unwrap()
}
