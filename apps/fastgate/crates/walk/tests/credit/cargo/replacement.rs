use super::*;
use fastgate_observe::{CargoProgram, CargoProgramCall, Kernel};
use fastgate_tree::{Answer, Digest, ShapeBuilder};
use fastgate_walk::{
    CargoOverwriteEvidence, CargoReplacementEvidence, Enrolment, NativeEvidence, RunCredit,
    enrol_reads, walk_native_with_evidence,
};
use std::fs;

#[test]
fn a_rebuilt_outputs_credited_shape_binds_only_its_replacement_bytes() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let input = root.join("source.rs");
    let target = root.join("target");
    let deps = target.join("deps");
    let temporary = deps.join("rmeta");
    let source = temporary.join("full.rmeta");
    let output = deps.join("lib.rmeta");
    fs::create_dir_all(&deps).unwrap();
    fs::write(&input, "source").unwrap();
    fs::write(&output, "old output").unwrap();
    let (roots, prelaunch, mut memo) = before_run(root, &target, "target/deps/lib.rmeta");
    let start = started(root);
    fs::create_dir(&temporary).unwrap();
    fs::write(&source, "new output").unwrap();
    fs::remove_file(&output).unwrap();
    fs::rename(&source, &output).unwrap();
    fs::remove_dir(&temporary).unwrap();
    let retired = snapshot(root, "target/deps/lib.rmeta");
    settled(&retired);
    let calls = check_calls(&input, &temporary, &source, &output);
    let lineage = calls.iter().map(|call| (call.order, call.pid)).collect();
    let programs = calls
        .iter()
        .map(|call| CargoProgramCall {
            order: call.order,
            pid: call.pid,
            program: CargoProgram::Rustc,
            exec_order: 0,
            exec_pid: 1,
        })
        .collect();
    let group = Digest::of(b"compiler");
    let walked = walk_native_with_evidence(
        &[log(root, calls)
            .with_verified_cargo_calls(lineage)
            .with_cargo_program_calls(programs)],
        &roots,
        CERTIFIED,
        Some(CargoScratch {
            workspace: root,
            artifacts: &BTreeMap::new(),
        }),
        1,
        NativeEvidence {
            groups: Some(&BTreeMap::from([((6, 1), vec![group])])),
            replacements: &[CargoReplacementEvidence {
                source,
                destination: output,
                directory_created: (3, 1),
                created: (4, 1),
                unlinked: Some((5, 1)),
                renamed: (6, 1),
                directory_removed: (7, 1),
                retired,
                calls: vec![(2, 1)],
            }],
            ..NativeEvidence::default()
        },
    )
    .unwrap();
    let sealed = BTreeMap::new();
    let run = RunCredit {
        host_before: Some(&prelaunch),
        ..proof(start, &sealed)
    };
    let credit = walked.credit(run, &mut memo, &NoLease).unwrap();
    assert_credited(&walked, credit, group);
}

fn before_run(
    root: &Path,
    target: &Path,
    output: &str,
) -> (Roots, fastgate_walk::HostBefore, Memo) {
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", target)
        .unwrap();
    let mut memo = Memo::new();
    before(root, "source.rs", &mut memo);
    before(root, output, &mut memo);
    let mut prior = ShapeBuilder::new();
    let deps = Label::new(Root::artifact("cargo").unwrap(), b"deps").unwrap();
    prior
        .ask(&deps, Ask::ENTER | Ask::STABLE_DIRECTORY)
        .unwrap();
    let prior = prior.finish().unwrap();
    let enrolled = enrol_reads(
        &roots,
        Enrolment {
            candidates: &[&prior],
            ..Enrolment::default()
        },
        &mut memo,
        &NoLease,
    )
    .unwrap();
    (roots, enrolled, memo)
}

#[test]
fn an_in_place_dep_info_overwrite_credits_new_bytes_and_refuses_an_alias_exec() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let target = root.join("target");
    let input = root.join("source.rs");
    let output = target.join("deps/unit.d");
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    fs::write(&input, "source").unwrap();
    fs::write(&output, "old output").unwrap();
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&output, &alias).unwrap();
    let (roots, prelaunch, mut memo) = before_run(root, &target, "target/deps/unit.d");
    let start = started(root);
    fs::write(&output, "new dep info").unwrap();
    let retired = snapshot(root, "target/deps/unit.d");
    settled(&retired);
    let overwrite = create_output(3, &output);
    assert!(matches!(&overwrite.kernel, Some(Kernel::Path(path)) if path == &output));
    let evidence = CargoOverwriteEvidence {
        path: output.clone(),
        opened: (3, 1),
        unlinked: None,
        retired,
        calls: vec![],
    };
    let walk = |calls| {
        walk_native_with_evidence(
            &[log(root, calls).with_verified_cargo_calls(vec![(3, 1)])],
            &roots,
            CERTIFIED,
            Some(CargoScratch {
                workspace: root,
                artifacts: &BTreeMap::new(),
            }),
            1,
            NativeEvidence {
                overwrites: std::slice::from_ref(&evidence),
                ..NativeEvidence::default()
            },
        )
    };
    let walked = walk(vec![read(&input), overwrite.clone()]).unwrap();
    let sealed = BTreeMap::new();
    let run = RunCredit {
        host_before: Some(&prelaunch),
        ..proof(start, &sealed)
    };
    let Credit::Credited { answers, .. } = walked.credit(run, &mut memo, &NoLease).unwrap() else {
        panic!("exact in-place rewrite should receive credit");
    };
    let label = Label::new(Root::artifact("cargo").unwrap(), b"deps/unit.d").unwrap();
    let id = walked.shape().find(&label).unwrap();
    assert_eq!(walked.shape().ask(id), Ask::READ);
    let Answer::Present(new) = &answers[id.index()] else {
        panic!("rewritten dep-info must be present");
    };
    assert_eq!(new.content, Some(Digest::of(b"new dep info")));
    let exec = question(2, &alias, Act::Exec, "execve");
    assert!(
        matches!(walk(vec![read(&input), exec, overwrite]), Err(Refusal::Unanswered { call: "execve", path, .. }) if path == output)
    );
}

fn check_calls(input: &Path, temporary: &Path, source: &Path, output: &Path) -> Vec<Question> {
    let mut from = question(6, source, Act::Change, "renameat");
    let mut to = question(6, output, Act::Change, "renameat");
    from.flags.clear();
    to.flags.clear();
    vec![
        read(input),
        question(2, output, Act::Stat, "statx"),
        question(3, temporary, Act::Change, "mkdir"),
        create_output(4, source),
        question(5, output, Act::Change, "unlink"),
        from,
        to,
        question(7, temporary, Act::Change, "rmdir"),
    ]
}

fn assert_credited(walked: &Walked, credit: Credit, group: Digest) {
    let artifact = Root::artifact("cargo").unwrap();
    let final_label = Label::new(artifact.clone(), b"deps/lib.rmeta").unwrap();
    let source_label = Label::new(artifact, b"deps/rmeta/full.rmeta").unwrap();
    let id = walked.shape().find(&final_label).unwrap();
    assert_eq!(walked.shape().ask(id), Ask::READ);
    assert!(walked.shape().find(&source_label).is_none());
    let shapes = walked.group_shapes().unwrap();
    assert!(shapes[&group].find(&final_label).is_some());
    let Credit::Credited { answers, .. } = credit else {
        panic!("{credit:?}");
    };
    let Answer::Present(final_output) = &answers[id.index()] else {
        panic!("the final output must be present");
    };
    assert_eq!(final_output.content, Some(Digest::of(b"new output")));
}
