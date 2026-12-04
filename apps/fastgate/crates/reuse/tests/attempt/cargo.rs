use super::*;
use fastgate_answer::Moment;
use fastgate_reuse::{CargoProofs, combined_cargo_shape, validate_cargo_inputs};
use fastgate_tree::Ask;
use fastgate_walk::walk_native_with_groups;
use std::collections::BTreeMap;

#[test]
fn cargo_publishes_a_rebuilt_companion_with_the_ordinary_verdict() {
    publishes_companion(None);
}

#[test]
fn cargo_publishes_the_actual_script_environment_with_its_execution_proof() {
    publishes_companion(Some(Digest::of(b"measured execution environment")));
}

fn publishes_companion(environment: Option<Digest>) {
    let fixture = Fixture::new();
    let parent = Digest::of(b"parent");
    let member = Digest::of(b"rebuilt crate");
    let mut writer = fixture.writer();
    let mut memo = Memo::new();
    let attempt = fixture.begin(&writer, &parent, &mut memo);
    let walk = grouped(&fixture, fixture.checkout.path().join("input"), member);
    assert!(walk.group_shapes().unwrap().contains_key(&member));
    let facts = Facts::new();
    let coverage = coverage();
    let labels = if environment.is_some() {
        Default::default()
    } else {
        coverage.rows().next().unwrap().1.clone()
    };
    let rebuilt = BTreeMap::from([(member, labels)]);
    let environments = environment
        .map(|digest| (member, digest))
        .into_iter()
        .collect();
    let result = attempt
        .prepare_cargo(
            complete(&walk, &facts, passed(&coverage)),
            &CargoProofs {
                rebuilt: &rebuilt,
                script_environments: &environments,
                reused: &[],
                retired: None,
            },
            &mut memo,
            &NoLease,
        )
        .unwrap();
    assert!(matches!(writer.push(result).unwrap(), Disposition::Pass(_)));
    assert!(fixture.store.segments().unwrap().is_empty());
    writer.publish().unwrap();
    assert_eq!(fixture.store.segments().unwrap().len(), 1);
    assert!(fixture.store.attempts(&member).unwrap().is_resolved());
    let child = load(&fixture, member, &facts);
    assert!(child.checkout_bound());
    let unit = Unit {
        weak: member,
        facts: &facts,
    };
    let validated = validate_cargo_inputs(
        &fixture.store,
        &fixture.checkout,
        &fixture.roots,
        &[unit],
        1,
    )
    .unwrap();
    let [Lookup::Hit(hit)] = validated.units.as_slice() else {
        panic!("the recorded companion did not validate")
    };
    assert_eq!(hit.record.script_environment, environment);
    let recipient_path = fixture._dir.path().join("recipient");
    std::fs::create_dir(&recipient_path).unwrap();
    let input = recipient_path.join("input");
    std::fs::copy(fixture.checkout.path().join("input"), &input).unwrap();
    let recipient = Checkout::of(&recipient_path).unwrap();
    let roots = Roots::new(recipient.path()).unwrap();
    settled(&recipient, "");
    settled(&recipient, "input");
    let units = [Unit {
        weak: member,
        facts: &facts,
    }];
    let imported = validate_cargo_inputs(&fixture.store, &recipient, &roots, &units, 1).unwrap();
    assert!(matches!(imported.units.as_slice(), [Lookup::Miss(_)]));
    std::fs::write(input, b"changed source").unwrap();
    settled(&recipient, "input");
    let changed = validate_cargo_inputs(&fixture.store, &recipient, &roots, &units, 1).unwrap();
    assert!(matches!(changed.units.as_slice(), [Lookup::Miss(_)]));
}

#[test]
fn cargo_flattens_a_validated_source_with_a_fresh_witness() {
    let fixture = Fixture::new();
    let extra = fixture.checkout.path().join("extra");
    std::fs::write(&extra, b"new compiler input").unwrap();
    settled(&fixture.checkout, "");
    settled(&fixture.checkout, "extra");
    let reused = Digest::of(b"reused crate");
    let rebuilt = Digest::of(b"rebuilt dependent");
    let parent = Digest::of(b"whole invocation");
    let mut memo = Memo::new();
    let mut writer = fixture.writer();
    passing(&fixture, &mut writer, &reused, &mut memo);
    writer.publish().unwrap();
    let facts = Facts::new();
    let mut writer = fixture.writer();
    let attempt = begin_both(&fixture, &writer, &parent, &mut memo);
    let retired = Moment::now().unwrap();
    let imports = [load(&fixture, reused, &facts)];
    let fresh = grouped(&fixture, extra, rebuilt);
    let combined = combined_cargo_shape(fresh.shape(), &imports).unwrap();
    let mut coverage = coverage();
    let check = coverage.rows().next().unwrap().0.clone();
    let extra = Label::new(Root::Checkout, b"extra").unwrap();
    for label in [Label::new(Root::Checkout, b"input").unwrap(), extra.clone()] {
        assert!(
            combined
                .ask(combined.find(&label).unwrap())
                .contains(Ask::READ)
        );
    }
    coverage.cover(&check, extra.clone()).unwrap();
    let outcome = Outcome::Completed(Completed {
        walk: Ok(&fresh),
        witness: &["input".into(), "extra".into()],
        facts: &facts,
        allow_old_external: false,
        verdict: passed(&coverage),
    });
    let finished = attempt
        .prepare_cargo(
            outcome,
            &CargoProofs {
                rebuilt: &BTreeMap::from([(rebuilt, [extra].into())]),
                script_environments: &BTreeMap::new(),
                reused: &imports,
                retired: Some(&retired),
            },
            &mut memo,
            &NoLease,
        )
        .unwrap();
    let disposition = writer.push(finished).unwrap();
    assert!(
        matches!(disposition, Disposition::Pass(_)),
        "{disposition:?}"
    );
    writer.publish().unwrap();
    let checked = load(&fixture, parent, &facts);
    assert!(checked.checkout_bound());
    assert_eq!(checked.shape().digest(), combined.digest());
    let dependent = load(&fixture, rebuilt, &facts);
    let inherited = Label::new(Root::Checkout, b"input").unwrap();
    assert!(dependent.shape().find(&inherited).is_some());
}

#[test]
fn cargo_refusal_after_the_segment_flush_prevents_the_derived_publication() {
    let fixture = Fixture::new();
    let reused = Digest::of(b"old crate");
    let whole = Digest::of(b"new run");
    let mut memo = Memo::new();
    let mut seed = fixture.writer();
    let key = passing(&fixture, &mut seed, &reused, &mut memo);
    seed.publish().unwrap();
    let facts = Facts::new();
    let mut writer = fixture.writer();
    let attempt = fixture.begin(&writer, &whole, &mut memo);
    let retired = Moment::now().unwrap();
    let input = load(&fixture, reused, &facts);
    let walked = fixture.walk();
    let prepared = attempt
        .prepare_cargo(
            complete(&walked, &facts, passed(&coverage())),
            &CargoProofs {
                rebuilt: &BTreeMap::new(),
                script_environments: &BTreeMap::new(),
                reused: &[input],
                retired: Some(&retired),
            },
            &mut memo,
            &NoLease,
        )
        .unwrap();
    assert!(matches!(
        writer.push(prepared).unwrap(),
        Disposition::Pass(_)
    ));
    let mut step = |step| {
        if step == fastgate_passes::Step::Flushed {
            fixture.store.refuse(&key).unwrap();
        }
    };
    assert!(writer.publish_stepped(&mut step).is_err());
    assert!(fixture.store.attempts(&whole).unwrap().is_resolved());
    assert_eq!(fixture.store.segments().unwrap().len(), 1);
}

#[test]
fn cargo_a_same_bytes_rewrite_does_not_span_the_run() {
    let fixture = Fixture::new();
    let extra = fixture.checkout.path().join("extra");
    std::fs::write(&extra, b"new compiler input").unwrap();
    settled(&fixture.checkout, "");
    settled(&fixture.checkout, "extra");
    let reused = Digest::of(b"reused crate");
    let mut memo = Memo::new();
    let mut writer = fixture.writer();
    passing(&fixture, &mut writer, &reused, &mut memo);
    writer.publish().unwrap();

    let whole = Digest::of(b"new run");
    let writer = fixture.writer();
    let attempt = begin_both(&fixture, &writer, &whole, &mut memo);
    std::fs::write(fixture.checkout.path().join("input"), b"checked contents").unwrap();
    settled(&fixture.checkout, "input");
    let facts = Facts::new();
    let retired = Moment::now().unwrap();
    let input = load(&fixture, reused, &facts);
    let fresh = read_walk(&fixture.roots, extra);
    let refused = attempt.prepare_cargo(
        complete(&fresh, &facts, passed(&Coverage::new())),
        &CargoProofs {
            rebuilt: &BTreeMap::new(),
            script_environments: &BTreeMap::new(),
            reused: &[input],
            retired: Some(&retired),
        },
        &mut memo,
        &NoLease,
    );
    match refused {
        Err(error) => assert!(error.cause.contains("checkout/input"), "{error:?}"),
        Ok(_) => panic!("the imported stamp postdates the launch"),
    }
    assert!(fixture.store.attempts(&whole).unwrap().is_resolved());
}

#[test]
fn cargo_a_proof_read_before_retirement_cannot_supply_skipped_inputs() {
    let fixture = Fixture::new();
    let reused = Digest::of(b"old crate");
    let whole = Digest::of(b"new run");
    let mut memo = Memo::new();
    let mut seed = fixture.writer();
    passing(&fixture, &mut seed, &reused, &mut memo);
    seed.publish().unwrap();
    let facts = Facts::new();
    let writer = fixture.writer();
    let attempt = fixture.begin(&writer, &whole, &mut memo);
    let input = load(&fixture, reused, &facts);
    let retired = Moment::now().unwrap();
    let walked = fixture.walk();
    let refused = attempt.prepare_cargo(
        complete(&walked, &facts, passed(&coverage())),
        &CargoProofs {
            rebuilt: &BTreeMap::new(),
            script_environments: &BTreeMap::new(),
            reused: &[input],
            retired: Some(&retired),
        },
        &mut memo,
        &NoLease,
    );
    match refused {
        Err(error) => assert!(error.cause.contains("before retirement"), "{error:?}"),
        Ok(_) => panic!("the imported proof was read before retirement"),
    }
    assert!(fixture.store.attempts(&whole).unwrap().is_resolved());
}

fn load(fixture: &Fixture, weak: Digest, facts: &Facts) -> fastgate_reuse::CheckedInputs {
    let unit = Unit { weak, facts };
    let mut batch = validate_cargo_inputs(
        &fixture.store,
        &fixture.checkout,
        &fixture.roots,
        &[unit],
        1,
    )
    .unwrap();
    match batch.units.remove(0) {
        Lookup::Hit(hit) => *hit.inputs.unwrap(),
        miss => panic!("expected an admitted Cargo input proof: {miss:?}"),
    }
}

fn grouped(fixture: &Fixture, path: PathBuf, member: Digest) -> Walked {
    let question = Question {
        order: 1,
        pid: 1,
        call: "openat",
        act: Act::Open,
        base: Base::Root,
        path: path.clone(),
        follow: Follow::Follow,
        flags: "O_RDONLY".into(),
        outcome: Recorded::Ok,
        kernel: Some(Kernel::Path(path)),
    };
    let root = fixture.checkout.path().to_path_buf();
    let log = QuestionLog::from_parts(root.clone(), root, vec![question], vec![], 0);
    walk_native_with_groups(
        &[log],
        &fixture.roots,
        Certified {
            portable: true,
            stable_paths: true,
        },
        None,
        1,
        &BTreeMap::from([((1, 1), vec![member])]),
    )
    .unwrap()
}

fn begin_both<'s>(
    fixture: &Fixture,
    writer: &Writer<'s>,
    weak: &Digest,
    memo: &mut Memo,
) -> Attempt<'s> {
    let enrolment = Enrolment {
        tracked: &["input".into(), "extra".into()],
        ..Enrolment::default()
    };
    writer
        .begin(weak, &fixture.roots, enrolment, memo, &NoLease)
        .unwrap()
}
