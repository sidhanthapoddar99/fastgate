use super::*;

fn proof(
    build: &Build,
    questions: Vec<Question>,
    overwrites: &[CargoOverwriteEvidence],
) -> CargoGeneratedOpens {
    let lineage = questions
        .iter()
        .filter(|q| q.pid == 101)
        .map(|q| (q.order, q.pid))
        .collect();
    let log = QuestionLog::from_parts(
        build.target.clone(),
        build.target.clone(),
        questions,
        Vec::new(),
        0,
    )
    .with_verified_cargo_calls(lineage);
    CargoGeneratedOpens::read_with_evidence(&log, &build.target, &[], overwrites)
}

fn overwrite(build: &Build, name: &str) -> (Question, CargoOverwriteEvidence) {
    let path = build.dir.join(name);
    fs::write(&path, "rebuilt bytes").unwrap();
    let retired = Root::pin(&build.target)
        .unwrap()
        .stat(path.strip_prefix(&build.target).unwrap())
        .unwrap();
    let first = open(3, &path, "O_CREAT|O_TRUNC|O_WRONLY");
    (
        first,
        CargoOverwriteEvidence {
            path,
            opened: (3, 101),
            unlinked: None,
            retired,
            calls: Vec::new(),
        },
    )
}

#[test]
fn an_exact_truncating_rewrite_and_authenticated_post_read_prove_regular_opens() {
    let build = Build::new();
    for name in [
        "unit.d",
        "output-lib-unit",
        "dep-test-integration-test-integration",
    ] {
        let (mut first, mut evidence) = overwrite(&build, name);
        let mut reader = open(4, &evidence.path, "O_RDONLY");
        reader.pid = 102;
        evidence.calls.push((4, 102));
        let mut questions = Vec::new();
        if name.starts_with("output-") {
            first.flags = "O_CREAT|O_WRONLY".into();
            questions.push(change(2, "unlink", &evidence.path));
            evidence.unlinked = Some((2, 101));
        } else {
            first.flags = "O_TRUNC|O_WRONLY".into();
        }
        questions.extend([first.clone(), reader.clone()]);
        assert!(!proof(&build, questions.clone(), &[]).proves(&first));
        let result = proof(&build, questions, &[evidence]);
        assert!(result.proves(&first), "{name}");
        assert!(result.proves(&reader), "{name}");
    }
}

#[test]
fn an_overwrite_refuses_an_old_exec_even_through_an_alias() {
    let build = Build::new();
    let (first, mut evidence) = overwrite(&build, "unit.d");
    let exec = Question {
        act: Act::Exec,
        kernel: Some(Kernel::Path(evidence.path.clone())),
        ..change(2, "execve", &build.dir.join("alias"))
    };
    evidence.calls.push((2, 101));
    assert!(!proof(&build, vec![exec, first.clone()], &[evidence]).proves(&first));
}

#[test]
fn an_overwrite_refuses_an_unauthenticated_reader_or_mixed_witness_stamps() {
    let build = Build::new();
    let (first, mut evidence) = overwrite(&build, "unit.d");
    let (_, alien) = overwrite(&build, "another.d");
    let reader = open(4, &evidence.path, "O_RDONLY");
    assert!(
        !proof(
            &build,
            vec![first.clone(), reader.clone()],
            &[evidence.clone()]
        )
        .proves(&first)
    );
    evidence.calls.push((4, 101));
    let mut mixed = evidence.clone();
    mixed.retired = alien.retired;
    assert!(!proof(&build, vec![first.clone(), reader], &[evidence, mixed]).proves(&first));
}
