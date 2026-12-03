use super::{CERTIFIED, before, log, proof, question, read, settled, snapshot, started};
use fastgate_answer::{Memo, NoLease};
use fastgate_observe::{Act, Follow, Question};
use fastgate_tree::{Ask, Label, Lane, Root};
use fastgate_walk::{ArtifactProof, CargoScratch, Credit, Roots, Walked, walk, walk_with_scratch};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn prepare_cargo(root: &Path, dep_info: &str) -> (Roots, BTreeMap<PathBuf, ArtifactProof>) {
    let target = root.join("target");
    let artifact = target.join("library");
    let sidecar = target.join("library.d");
    std::fs::create_dir(&target).unwrap();
    std::fs::create_dir(root.join("ignored")).unwrap();
    std::fs::write(&artifact, b"artifact").unwrap();
    std::fs::write(&sidecar, dep_info).unwrap();
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &target)
        .unwrap();
    let artifacts = BTreeMap::from([(
        artifact,
        ArtifactProof {
            stamp: snapshot(root, "target/library"),
            dep_info: sidecar,
            dep_info_stamp: snapshot(root, "target/library.d"),
        },
    )]);
    (roots, artifacts)
}

fn walk_cargo(root: &Path, roots: &Roots, artifacts: &BTreeMap<PathBuf, ArtifactProof>) -> Walked {
    let cargo = CargoScratch {
        workspace: root,
        artifacts,
    };
    walk_with_scratch(
        &[log(root, vec![read(&root.join("target/library"))])],
        roots,
        CERTIFIED,
        Some(cargo),
    )
    .unwrap()
}

fn cargo_memo(root: &Path) -> Memo {
    let mut memo = Memo::new();
    before(root, "target/library", &mut memo);
    before(root, "target/library.d", &mut memo);
    settled(&snapshot(root, "target"));
    settled(&snapshot(root, "ignored"));
    memo
}

#[test]
fn cargo_dep_info_with_proved_file_inputs_can_receive_credit() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let (roots, artifacts) = prepare_cargo(root, "target/library: ignored/payload.bin\n");
    std::fs::write(root.join("ignored/payload.bin"), b"include_bytes payload").unwrap();
    let mut memo = cargo_memo(root);
    before(root, "ignored/payload.bin", &mut memo);
    let start = started(root);
    let walked = walk_cargo(root, &roots, &artifacts);
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(credit, Credit::Credited { checkout: None, .. }));
}

#[test]
fn cargo_dep_info_preserves_ignored_include_bytes_with_an_environment_dependency() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let (roots, artifacts) = prepare_cargo(
        root,
        "target/library: ignored/payload.bin\n# env-dep:FIXTURE_TEST_FEATURE=on\n",
    );
    std::fs::write(root.join("ignored/payload.bin"), b"include_bytes payload").unwrap();
    let mut memo = cargo_memo(root);
    before(root, "ignored/payload.bin", &mut memo);
    let start = started(root);
    let walked = walk_cargo(root, &roots, &artifacts);
    crate::walk::asked(
        walked.shape(),
        Root::Checkout,
        b"ignored/payload.bin",
        Ask::READ,
    );
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(credit, Credit::ShapeOnly { scratch, uncredited }
        if scratch == [root.join("target/library")] && uncredited.is_empty()));
}

#[test]
fn an_absent_dep_info_source_cannot_prove_artifact_input_bytes() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let (roots, artifacts) = prepare_cargo(root, "target/library: ignored/payload.bin\n");
    let mut memo = cargo_memo(root);
    let start = started(root);
    let walked = walk_cargo(root, &roots, &artifacts);
    crate::walk::asked(
        walked.shape(),
        Root::Checkout,
        b"ignored/payload.bin",
        Ask::EXISTS,
    );
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(credit, Credit::ShapeOnly { scratch, uncredited }
        if scratch == [root.join("target/library")] && uncredited.is_empty()));
}

#[test]
fn an_artifact_without_rerun_inputs_is_operational_and_bound_to_the_checkout() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let target = root.join("target");
    let generated = target.join("generated");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(&generated, b"build script output").unwrap();
    let mut memo = Memo::new();
    before(root, "target/generated", &mut memo);
    settled(&snapshot(root, "target"));
    let start = started(root);
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &target)
        .unwrap();
    let walked = walk(&[log(root, vec![read(&generated)])], &roots, CERTIFIED).unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    let Credit::Credited {
        lane: Lane::Operational(reasons),
        checkout,
        ..
    } = credit
    else {
        panic!("{credit:?}")
    };
    assert_eq!(checkout.as_deref(), Some(root));
    assert!(
        reasons
            .iter()
            .any(|reason| reason == "scratch artifact without input proof")
    );
}

fn check_outputs(root: &Path, questions: Vec<Question>, memo: &mut Memo) -> (Walked, Credit) {
    let start = started(root);
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &root.join("target"))
        .unwrap();
    let walked = walk_with_scratch(
        &[log(root, questions)],
        &roots,
        CERTIFIED,
        Some(CargoScratch {
            workspace: root,
            artifacts: &BTreeMap::new(),
        }),
    )
    .unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), memo, &NoLease)
        .unwrap();
    (walked, credit)
}

fn create_output(order: u64, path: &Path) -> Question {
    let mut open = read(path);
    open.order = order;
    open.flags = "O_WRONLY|O_CREAT|O_TRUNC".into();
    open
}

#[test]
fn clippy_reuses_only_the_output_it_produced_before_opening_it() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let input = root.join("input");
    let target = root.join("target");
    let temporary = target.join("out.tmp");
    let output = target.join("out");
    std::fs::write(&input, b"producer input").unwrap();
    std::fs::create_dir(&target).unwrap();
    std::fs::write(&output, b"producer output").unwrap();
    let mut memo = Memo::new();
    before(root, "input", &mut memo);
    settled(&snapshot(root, "target"));
    let mut from = question(3, &temporary, Act::Change, "rename");
    let mut to = question(3, &output, Act::Change, "rename");
    from.follow = Follow::NoFollow;
    to.follow = Follow::NoFollow;
    let mut read_output = read(&output);
    read_output.order = 4;
    let mut create = create_output(2, &temporary);
    create.flags = "O_WRONLY|O_CREAT|O_EXCL".into();
    let (walked, credit) = check_outputs(
        root,
        vec![read(&input), create, from, to, read_output],
        &mut memo,
    );
    let artifact = Label::new(Root::artifact("cargo").unwrap(), b"out").unwrap();
    assert!(walked.shape().find(&artifact).is_none());
    walked.audit_witness(&[output]).unwrap();
    assert!(matches!(credit, Credit::Credited { .. }), "{credit:?}");
}

#[test]
fn truncation_does_not_prove_the_old_inode_is_a_new_output() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let target = root.join("target");
    let output = target.join("out");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(&output, b"preexisting inode").unwrap();
    let mut memo = Memo::new();
    before(root, "target/out", &mut memo);
    settled(&snapshot(root, "target"));
    let mut reopened = read(&output);
    reopened.order = 2;
    let (_, credit) = check_outputs(root, vec![create_output(1, &output), reopened], &mut memo);
    assert!(matches!(credit, Credit::ShapeOnly { scratch, .. } if scratch == [output]));
}

#[test]
fn clippy_refuses_a_previous_artifact_even_if_it_replaces_the_file_later() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let target = root.join("target");
    let output = target.join("out");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(&output, b"preexisting artifact").unwrap();
    let mut memo = Memo::new();
    before(root, "target/out", &mut memo);
    settled(&snapshot(root, "target"));
    let (_, credit) = check_outputs(
        root,
        vec![read(&output), create_output(2, &output)],
        &mut memo,
    );
    assert!(matches!(credit, Credit::ShapeOnly { scratch, .. } if scratch == [output]));
}

#[test]
fn path_only_create_flags_do_not_prove_ownership_of_an_old_artifact() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let target = root.join("target");
    let output = target.join("out");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(&output, b"preexisting artifact").unwrap();
    let source = root.join("source");
    std::fs::write(&source, b"source input").unwrap();
    let mut memo = Memo::new();
    before(root, "source", &mut memo);
    before(root, "target/out", &mut memo);
    settled(&snapshot(root, "target"));
    let mut path_only = read(&output);
    path_only.order = 1;
    path_only.flags = "O_PATH|O_CREAT|O_EXCL".into();
    let mut input = read(&output);
    input.order = 2;
    let (_, credit) = check_outputs(root, vec![read(&source), path_only, input], &mut memo);
    assert!(matches!(credit, Credit::ShapeOnly { scratch, .. } if scratch == [output]));
}
