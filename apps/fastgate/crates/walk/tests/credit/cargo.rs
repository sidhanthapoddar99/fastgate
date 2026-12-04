mod directory;
mod replacement;

use super::{CERTIFIED, before, log, proof, question, read, settled, snapshot, started};
use fastgate_answer::{Memo, NoLease};
use fastgate_observe::{Act, Follow, Outcome, Question};
use fastgate_tree::{Ask, Label, Lane, Root};
use fastgate_walk::{
    ArtifactProof, CargoScratch, Credit, Refusal, Roots, Walked, walk, walk_with_scratch,
};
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
    let lineage = questions
        .iter()
        .map(|call| (call.order, call.pid))
        .collect();
    let walked = walk_with_scratch(
        &[log(root, questions).with_verified_cargo_calls(lineage)],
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
    let mut from = question(3, &temporary, Act::Change, "renameat2");
    let mut to = question(3, &output, Act::Change, "renameat2");
    for operand in [&mut from, &mut to] {
        operand.follow = Follow::NoFollow;
        operand.flags = "RENAME_NOREPLACE".into();
    }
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
fn a_cargo_generated_fingerprint_keeps_its_source_input() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let input = root.join("input");
    let target = root.join("target");
    let directory = target.join("fingerprint");
    let output = directory.join("dep-lib");
    std::fs::write(&input, b"producer input").unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(&output, b"producer output").unwrap();
    let mut memo = Memo::new();
    before(root, "input", &mut memo);
    settled(&snapshot(root, "target"));
    let mut reopened = read(&output);
    reopened.order = 3;
    let (walked, credit) = check_outputs(
        root,
        vec![
            read(&input),
            question(1, &directory, Act::Change, "mkdir"),
            create_output(2, &output),
            reopened,
        ],
        &mut memo,
    );
    crate::walk::asked(walked.shape(), Root::Checkout, b"input", Ask::READ);
    let label = Label::new(Root::artifact("cargo").unwrap(), b"fingerprint/dep-lib").unwrap();
    assert!(walked.shape().find(&label).is_none());
    walked.audit_witness(&[output]).unwrap();
    assert!(matches!(credit, Credit::Credited { .. }), "{credit:?}");
}

fn missing_cargo_directory(
    ancestor_pid: u32,
    errno: &str,
    (act, call): (Act, &'static str),
) -> Result<Walked, Refusal> {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let target = root.join("target");
    let parent = target.join("dependency");
    let directory = parent.join("out");
    let input = root.join("input");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(&input, b"source input").unwrap();
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &target)
        .unwrap();
    let mut failed = question(1, &directory, act, call);
    failed.outcome = Outcome::Error(errno.into());
    if call == "access" {
        failed.flags = "F_OK".into();
    }
    let mut ancestor = question(2, &parent, Act::Change, "mkdir");
    ancestor.pid = ancestor_pid;
    let mut source = read(&input);
    source.order = 0;
    let calls = vec![
        source,
        failed,
        ancestor,
        question(3, &directory, Act::Change, "mkdirat"),
    ];
    let proof = calls
        .iter()
        .filter(|call| call.pid == 1)
        .map(|call| (call.order, call.pid))
        .collect();
    walk_with_scratch(
        &[log(root, calls).with_verified_cargo_calls(proof)],
        &roots,
        CERTIFIED,
        Some(CargoScratch {
            workspace: root,
            artifacts: &BTreeMap::new(),
        }),
    )
}

#[test]
fn recursive_cargo_mkdirs_replay_their_own_missing_parent() {
    let walked = missing_cargo_directory(1, "ENOENT", (Act::Change, "mkdir")).unwrap();
    crate::walk::asked(walked.shape(), Root::Checkout, b"input", Ask::READ);
}

#[test]
fn recursive_cargo_mkdirs_refuse_a_foreign_parent_or_a_different_error() {
    for (actor, errno) in [(2, "ENOENT"), (1, "EACCES")] {
        assert!(matches!(
            missing_cargo_directory(actor, errno, (Act::Change, "mkdir")),
            Err(Refusal::Mismatch { .. })
        ));
    }
}

#[test]
fn cargo_output_directory_lookups_replay_their_own_later_creation() {
    for lookup in [
        (Act::Stat, "statx"),
        (Act::Stat, "access"),
        (Act::Open, "openat"),
    ] {
        let walked = missing_cargo_directory(1, "ENOENT", lookup).unwrap();
        crate::walk::asked(walked.shape(), Root::Checkout, b"input", Ask::READ);
        assert!(matches!(
            missing_cargo_directory(2, "ENOENT", lookup),
            Err(Refusal::Mismatch { .. })
        ));
    }
}

#[test]
fn a_cargo_lookup_stays_a_question_when_its_name_is_never_created() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let target = root.join("target");
    let missing = target.join("missing");
    std::fs::create_dir(&target).unwrap();
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &target)
        .unwrap();
    let mut lookup = question(0, &missing, Act::Stat, "statx");
    lookup.outcome = Outcome::Error("ENOENT".into());
    let walked = walk_with_scratch(
        &[log(root, vec![lookup])],
        &roots,
        CERTIFIED,
        Some(CargoScratch {
            workspace: root,
            artifacts: &BTreeMap::new(),
        }),
    )
    .unwrap();
    let name = Label::new(Root::artifact("cargo").unwrap(), b"missing").unwrap();
    assert!(walked.shape().find(&name).is_some());
}

#[test]
fn a_cargo_pid_cannot_waive_a_read_after_leaving_the_verified_lineage() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let input = root.join("source");
    let target = root.join("target");
    let output = target.join("out");
    std::fs::write(&input, b"producer input").unwrap();
    std::fs::create_dir(&target).unwrap();
    std::fs::write(&output, b"generated output").unwrap();
    let mut memo = Memo::new();
    before(root, "source", &mut memo);
    settled(&snapshot(root, "target"));
    let start = started(root);
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &target)
        .unwrap();
    let mut create = create_output(2, &output);
    create.flags = "O_WRONLY|O_CREAT|O_EXCL".into();
    let mut foreign = read(&output);
    foreign.order = 3;
    // The task that made the output has since exec'd an unverified program.
    let log =
        log(root, vec![read(&input), create, foreign]).with_verified_cargo_calls(vec![(2, 1)]);
    let walked = walk_with_scratch(
        &[log],
        &roots,
        CERTIFIED,
        Some(CargoScratch {
            workspace: root,
            artifacts: &BTreeMap::new(),
        }),
    )
    .unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(credit, Credit::ShapeOnly { scratch, .. } if scratch == [output]));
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
