use super::{CERTIFIED, before, log, proof, read, settled, snapshot, started};
use fastgate_answer::{Memo, NoLease};
use fastgate_tree::{Ask, Lane, Root};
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
