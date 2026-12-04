use super::*;

#[test]
fn a_real_subset_requires_matching_omitted_programs_and_a_compiled_run() {
    let a = CaseId("suite one".into());
    let b = CaseId("other omitted".into());
    let docs = CaseId("rustdoc/crate smoke".into());
    let mut selection = Selection {
        inventory: vec![a.clone(), b, docs.clone()],
        run: vec![docs.clone()],
        ..Selection::default()
    };
    assert!(selection.bind("other", Digest([3; 32])).is_some());
    assert!(selection.bind("other", Digest([3; 32])).is_some());
    assert!(selection.bind("other", Digest([4; 32])).is_none());
    assert!(selection.bind("", Digest([3; 32])).is_none());
    selection.run.push(a);
    let Some(authorization) = selection.finish(
        Digest::default(),
        RustCaseMode::TracedProducer,
        Some(RebuildSnapshot::new()),
    ) else {
        panic!("expected a compiled subset with doctests");
    };
    assert!(authorization.subset.runs(&docs));
}

#[test]
fn runtime_hedge_reselects_after_a_cohort_changes_and_checks_the_retired_run() {
    let changed = CaseId("changed first draw".into());
    let sample = CaseId("sample surviving draw".into());
    let oldest = CaseId("oldest oldest pass".into());
    let kept = CaseId("kept remaining pass".into());
    let cases = [
        changed.clone(),
        sample.clone(),
        oldest.clone(),
        kept.clone(),
    ];
    let mut selection = Selection {
        inventory: cases.to_vec(),
        run: vec![changed.clone()],
        ..Selection::default()
    };
    for (i, case) in cases.iter().enumerate() {
        let byte = u8::try_from(i + 1).unwrap();
        let proof = Omission {
            id: Opaque([byte; 32]),
            class: CutUnit {
                weak: Digest::default(),
                shape: Digest::default(),
                key: Digest::default(),
            },
            cohort: Digest([byte; 32]),
            pass: [4, 3, 1, 2][i],
        };
        selection.hedge.insert(case.clone(), proof.clone());
        if case != &changed {
            selection.omit(case, proof).unwrap();
        }
    }
    let mode = RustCaseMode::RetiredExecutables;
    let mut authorization = selection.finish(Digest::default(), mode, None).unwrap();
    let mut cohorts = BTreeMap::from([
        ("changed".into(), [1; 32]),
        ("sample".into(), [2; 32]),
        ("oldest".into(), [3; 32]),
        ("kept".into(), [4; 32]),
    ]);
    authorization.subset = authorization
        .subset
        .with_runtime_hedge(
            cases.to_vec(),
            vec![oldest.clone(), kept, sample.clone(), changed.clone()],
            cohorts.clone(),
        )
        .unwrap();
    cohorts.insert("changed".into(), [5; 32]);

    let hedges = authorization.compared_hedges(Some(&cohorts));
    assert!(!hedges.contains(&changed));
    assert_eq!(
        hedges.into_iter().collect::<Vec<_>>(),
        [oldest.clone(), sample.clone()]
    );
    assert!(authorization.compared_hedges(None).is_empty());
    assert!(!authorization.retired_omissions_match(&authorization.subset, &cohorts));

    let applied = CaseSubset::new(cases.to_vec(), vec![changed, oldest, sample])
        .unwrap()
        .with_mode(mode)
        .bind_executables(BTreeMap::from([("kept".into(), [4; 32])]))
        .unwrap();
    assert!(authorization.retired_omissions_match(&applied, &cohorts));
    cohorts.remove("kept");
    assert!(!authorization.retired_omissions_match(&applied, &cohorts));
}
