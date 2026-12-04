use super::*;
use crate::settle::settle_tree;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;

/// A captured build root at `parent/root`, with an unrelated folder beside it.
fn captured() -> (tempfile::TempDir, ArtifactSnapshot) {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("root");
    fs::create_dir_all(root.join("out/nested")).unwrap();
    fs::write(root.join("out/nested/generated"), b"bytes").unwrap();
    fs::create_dir(parent.path().join("sibling")).unwrap();
    settle_tree(parent.path());
    let snapshot = ArtifactSnapshot::capture(&root).unwrap().unwrap();
    assert_eq!(snapshot.verify_namespace(), Ok(()));
    (parent, snapshot)
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_mode_change_on_an_unrelated_sibling_folder_keeps_the_namespace() {
    let (parent, snapshot) = captured();
    chmod(&parent.path().join("sibling"), 0o750);
    assert_eq!(snapshot.verify_namespace(), Ok(()));
}

#[test]
fn a_mode_change_on_a_captured_folder_breaks_the_namespace() {
    let (parent, snapshot) = captured();
    chmod(&parent.path().join("root/out/nested"), 0o750);
    assert_eq!(snapshot.verify_namespace(), Err(Refused::Changed));
}

#[test]
fn a_mode_change_on_the_root_parent_breaks_the_namespace() {
    let (parent, snapshot) = captured();
    chmod(parent.path(), 0o750);
    let verdict = snapshot.verify_namespace();
    chmod(parent.path(), 0o700);
    assert_eq!(verdict, Err(Refused::Changed));
}
