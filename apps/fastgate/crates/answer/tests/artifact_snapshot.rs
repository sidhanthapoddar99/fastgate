use crate::common::Tree;
use fastgate_answer::{ArtifactSnapshot, NoLease, Refused};
use fastgate_tree::Digest;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::SystemTime;

#[test]
fn a_retimed_child_does_not_change_its_watched_parent_identity() {
    let tree = Tree::new();
    tree.write("target/debug/out/libcrate.rmeta", b"compiled");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();
    fs::File::open(tree.path("target/debug/out/libcrate.rmeta"))
        .unwrap()
        .set_times(
            fs::FileTimes::new()
                .set_accessed(SystemTime::UNIX_EPOCH)
                .set_modified(SystemTime::UNIX_EPOCH),
        )
        .unwrap();

    snapshot.verify_namespace().unwrap();
    assert!(snapshot.absent(Path::new("debug/out/libcrate.rlib")));
    fs::set_permissions(
        tree.path("target/debug/out"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    assert_eq!(snapshot.verify_namespace(), Err(Refused::Changed));
}

#[test]
fn a_settled_hard_link_keeps_its_content_when_other_outputs_appear() {
    let tree = Tree::new();
    tree.write("target/debug/deps/libcrate.rmeta", b"compiled");
    fs::hard_link(
        tree.path("target/debug/deps/libcrate.rmeta"),
        tree.path("target/libcrate.rmeta"),
    )
    .unwrap();
    let before = tree.settle("target/debug/deps/libcrate.rmeta");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();
    assert_eq!(
        snapshot.stamp(Path::new("debug/deps/libcrate.rmeta")),
        Some(before)
    );
    tree.write("target/another-output", b"other bytes");

    snapshot.verify_root().unwrap();
    for name in ["debug/deps/libcrate.rmeta", "libcrate.rmeta"] {
        let observed = snapshot.read_unchanged(Path::new(name), &NoLease).unwrap();
        assert_eq!(observed.stamp(), &before);
        assert_eq!(observed.digest(), &Digest::of(b"compiled").0);
    }
}

#[test]
fn bytes_written_after_capture_cannot_prove_a_pre_launch_artifact() {
    let tree = Tree::new();
    tree.write("target/dep-lib", b"old");
    let before = tree.settle("target/dep-lib");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.stamp(Path::new("dep-lib")), Some(before));
    tree.write("target/dep-lib", b"new");
    tree.write("target/late.rmeta", b"new");
    tree.settle("target/dep-lib");

    assert_eq!(
        snapshot.read_unchanged(Path::new("dep-lib"), &NoLease),
        Err(Refused::Changed)
    );
    assert!(snapshot.stamp(Path::new("late.rmeta")).is_none());
    assert!(
        snapshot
            .read_unchanged(Path::new("late.rmeta"), &NoLease)
            .is_err()
    );
}

#[test]
fn a_replaced_target_refuses_even_with_the_same_artifact_inode() {
    let tree = Tree::new();
    tree.write("target/libcrate.rmeta", b"compiled");
    tree.mkdir("new-target");
    fs::hard_link(
        tree.path("target/libcrate.rmeta"),
        tree.path("new-target/libcrate.rmeta"),
    )
    .unwrap();
    let before = tree.settle("target/libcrate.rmeta");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.stamp(Path::new("libcrate.rmeta")), Some(before));

    fs::rename(tree.path("target"), tree.path("old-target")).unwrap();
    fs::rename(tree.path("new-target"), tree.path("target")).unwrap();
    assert_eq!(tree.settle("target/libcrate.rmeta"), before);
    assert_eq!(snapshot.verify_root(), Err(Refused::Changed));
    assert_eq!(
        snapshot.read_unchanged(Path::new("libcrate.rmeta"), &NoLease),
        Err(Refused::Changed)
    );
}

#[test]
fn links_and_forbidden_names_contribute_no_artifact_stamp() {
    let tree = Tree::new();
    tree.write("other/libcrate.rmeta", b"compiled");
    tree.mkdir("target");
    tree.link("target/libcrate.rmeta", "../other/libcrate.rmeta");
    tree.link("target/debug", "../other");
    tree.link("target/.env", "../other/libcrate.rmeta");
    tree.link("linked-target", "target");

    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();
    for label in ["libcrate.rmeta", "debug/libcrate.rmeta", ".env"] {
        assert!(snapshot.stamp(Path::new(label)).is_none());
        assert!(snapshot.read_unchanged(Path::new(label), &NoLease).is_err());
    }
    assert!(ArtifactSnapshot::capture(&tree.path("linked-target")).is_err());
    assert!(
        ArtifactSnapshot::capture(&tree.path("missing-target"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_subdirectory_replaced_with_the_same_artifact_inode_refuses() {
    let tree = Tree::new();
    tree.write("target/debug/dep-lib", b"compiled");
    tree.mkdir("incoming");
    fs::hard_link(
        tree.path("target/debug/dep-lib"),
        tree.path("incoming/dep-lib"),
    )
    .unwrap();
    let before = tree.settle("target/debug/dep-lib");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();

    fs::rename(tree.path("target/debug"), tree.path("old")).unwrap();
    fs::rename(tree.path("incoming"), tree.path("target/debug")).unwrap();
    assert_eq!(tree.settle("target/debug/dep-lib"), before);
    assert_eq!(
        snapshot.read_unchanged(Path::new("debug/dep-lib"), &NoLease),
        Err(Refused::Changed)
    );
}

#[test]
fn a_target_cannot_be_renamed_away_and_restored_across_an_artifact_read() {
    let tree = Tree::new();
    tree.write("target/debug/dep-lib", b"compiled");
    tree.settle("target/debug/dep-lib");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();

    fs::rename(tree.path("target"), tree.path("parked")).unwrap();
    tree.write("target/debug/dep-lib", b"substitute");
    assert_eq!(
        fs::read(tree.path("target/debug/dep-lib")).unwrap(),
        b"substitute"
    );
    fs::rename(tree.path("target"), tree.path("substitute")).unwrap();
    fs::rename(tree.path("parked"), tree.path("target")).unwrap();
    assert_eq!(
        snapshot.read_unchanged(Path::new("debug/dep-lib"), &NoLease),
        Err(Refused::Changed)
    );
}

#[test]
fn an_ancestor_of_the_target_cannot_be_renamed_away_and_restored() {
    let tree = Tree::new();
    tree.write("build/target/debug/dep-lib", b"compiled");
    tree.settle("build/target/debug/dep-lib");
    let snapshot = ArtifactSnapshot::capture(&tree.path("build/target"))
        .unwrap()
        .unwrap();

    fs::rename(tree.path("build"), tree.path("parked")).unwrap();
    tree.write("build/target/debug/dep-lib", b"substitute");
    assert_eq!(
        fs::read(tree.path("build/target/debug/dep-lib")).unwrap(),
        b"substitute"
    );
    fs::rename(tree.path("build"), tree.path("substitute")).unwrap();
    fs::rename(tree.path("parked"), tree.path("build")).unwrap();
    assert_eq!(
        snapshot.read_unchanged(Path::new("debug/dep-lib"), &NoLease),
        Err(Refused::Changed)
    );
}

#[test]
fn a_nested_directory_cannot_be_renamed_away_and_restored() {
    let tree = Tree::new();
    tree.write("target/debug/deps/dep-lib", b"compiled");
    let before = tree.settle("target/debug/deps/dep-lib");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();

    fs::rename(tree.path("target/debug/deps"), tree.path("parked")).unwrap();
    tree.write("target/debug/deps/dep-lib", b"substitute");
    fs::rename(tree.path("target/debug/deps"), tree.path("substitute")).unwrap();
    fs::rename(tree.path("parked"), tree.path("target/debug/deps")).unwrap();

    assert_eq!(tree.settle("target/debug/deps/dep-lib"), before);
    assert_eq!(snapshot.verify_namespace(), Err(Refused::Changed));
    assert!(!snapshot.absent(Path::new("debug/deps/missing")));
}

#[test]
fn an_exact_absence_survives_sibling_files_and_generated_directories() {
    let tree = Tree::new();
    tree.write("target/debug/sibling", b"old");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();
    tree.write("target/debug/sibling", b"changed");
    tree.write("target/debug/new-output", b"new");
    tree.mkdir("target/debug/generated");
    fs::remove_dir(tree.path("target/debug/generated")).unwrap();

    snapshot.verify_namespace().unwrap();
    assert!(snapshot.absent(Path::new("debug/missing")));
    assert!(snapshot.absent(Path::new("root-missing")));
    assert!(!snapshot.absent(Path::new("debug/new-output")));
    assert!(!snapshot.absent(Path::new("debug/unseen/missing")));
    assert!(!snapshot.absent(Path::new("debug/missing/")));
    assert!(!snapshot.absent(Path::new("debug/.env")));
}

#[test]
fn removing_a_preexisting_symlink_or_fifo_does_not_prove_absence() {
    use rustix::fs::{CWD, Mode, mkfifoat};

    let tree = Tree::new();
    tree.mkdir("target/debug");
    tree.link("target/debug/old-link", "nowhere");
    mkfifoat(CWD, tree.path("target/debug/old-fifo"), Mode::RUSR).unwrap();
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();
    for name in ["debug/old-link", "debug/old-fifo"] {
        assert!(snapshot.stamp(Path::new(name)).is_none());
        fs::remove_file(tree.path(&format!("target/{name}"))).unwrap();
        assert!(!snapshot.absent(Path::new(name)), "{name}");
    }
    snapshot.verify_namespace().unwrap();
}

#[test]
fn an_absent_leaf_cannot_be_proved_under_a_replacement_directory() {
    let tree = Tree::new();
    tree.mkdir("target/debug");
    let snapshot = ArtifactSnapshot::capture(&tree.path("target"))
        .unwrap()
        .unwrap();
    assert!(snapshot.absent(Path::new("debug/missing")));

    fs::rename(tree.path("target/debug"), tree.path("parked")).unwrap();
    tree.mkdir("target/debug");
    assert!(!snapshot.absent(Path::new("debug/missing")));
}
