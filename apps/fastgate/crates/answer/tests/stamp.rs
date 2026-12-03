use crate::common::Tree;
use fastgate_answer::{Kind, STAMP_LEN, SharedTemp, Stamp, same_shared_temp};
use std::{
    fs::{self, OpenOptions, Permissions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
};

#[test]
fn a_write_moves_size_mtime_and_ctime() {
    let tree = Tree::new();
    tree.write("a", b"one");
    let before = tree.settle("a");
    let mut file = OpenOptions::new()
        .append(true)
        .open(tree.path("a"))
        .unwrap();
    file.write_all(b"two").unwrap();
    drop(file);
    let after = tree.root.stat(Path::new("a")).unwrap();
    assert_ne!(after.size(), before.size());
    assert_ne!(after.modified(), before.modified());
    assert_ne!(after.changed(), before.changed());
    assert_eq!(after.inode(), before.inode());
}

#[test]
fn a_chmod_moves_mode_and_ctime() {
    let tree = Tree::new();
    tree.write("a", b"one");
    let before = tree.settle("a");
    fs::set_permissions(tree.path("a"), Permissions::from_mode(0o751)).unwrap();
    let after = tree.root.stat(Path::new("a")).unwrap();
    assert_eq!(after.mode(), 0o751);
    assert_ne!(after.mode(), before.mode());
    assert_ne!(after.changed(), before.changed());
}

#[test]
fn a_rename_over_moves_the_inode_and_birth() {
    let tree = Tree::new();
    tree.write("a", b"same");
    let before = tree.settle("a");
    tree.write("b", b"same");
    fs::rename(tree.path("b"), tree.path("a")).unwrap();
    let after = tree.root.stat(Path::new("a")).unwrap();
    assert_ne!(after.inode(), before.inode());
    assert_ne!(after, before);
    assert_eq!(after.size(), before.size());
}

#[test]
fn an_added_hard_link_moves_the_link_count_and_ctime() {
    let tree = Tree::new();
    tree.write("a", b"one");
    let before = tree.settle("a");
    fs::hard_link(tree.path("a"), tree.path("c")).unwrap();
    let after = tree.root.stat(Path::new("a")).unwrap();
    assert_eq!(after.links(), before.links() + 1);
    assert_ne!(after.changed(), before.changed());
    assert_eq!(after.inode(), before.inode());
    assert_eq!(after.modified(), before.modified());
}

#[test]
fn a_same_size_rewrite_changes_the_stamp() {
    let tree = Tree::new();
    tree.write("a", b"abc");
    let before = tree.settle("a");
    tree.write("a", b"xyz");
    let after = tree.root.stat(Path::new("a")).unwrap();
    assert_eq!(after.size(), before.size());
    assert_eq!(after.inode(), before.inode());
    assert_ne!(after, before);
}

#[test]
fn a_stamp_is_eighty_bytes_and_round_trips() {
    let tree = Tree::new();
    tree.write("a", b"one");
    tree.mkdir("d");
    for label in ["a", "d", ""] {
        let stamp = tree.root.stat(Path::new(label)).unwrap();
        let bytes = stamp.to_bytes();
        assert_eq!(bytes.len(), STAMP_LEN);
        assert_eq!(STAMP_LEN, 80);
        assert_eq!(Stamp::from_bytes(&bytes), Some(stamp));
    }
    let file = tree.root.stat(Path::new("a")).unwrap();
    assert_eq!(file.kind(), Kind::File);
    assert_eq!(
        tree.root.stat(Path::new("d")).unwrap().kind(),
        Kind::Directory
    );
    assert_eq!(file.mount(), tree.root.stamp().mount());
}

#[test]
fn a_root_on_a_qualified_file_system_has_no_operational_reason() {
    let tree = Tree::new();
    let file_system = tree.root.file_system();
    let name = file_system
        .name()
        .expect("the scratch file system is identified");
    if ["ext4", "xfs", "btrfs", "tmpfs"].contains(&name) {
        assert_eq!(file_system.operational_reason(), None);
    } else {
        let reason = file_system.operational_reason().expect("a reason");
        assert!(reason.contains(name), "{reason}");
    }
}

#[test]
fn shared_temp_identity_allows_entry_churn_but_binds_the_directory() {
    let tree = Tree::new();
    tree.mkdir("anchor");
    fs::set_permissions(tree.path("anchor"), Permissions::from_mode(0o755)).unwrap();
    let stamp = |path| tree.root.stat(Path::new(path)).unwrap();
    let first = stamp("anchor");
    tree.mkdir("anchor/unrelated");
    let churned = stamp("anchor");
    assert_ne!(first, churned);
    assert!(same_shared_temp(&first, &churned));

    tree.mkdir("replacement");
    tree.link("alias", "anchor");
    assert!(!same_shared_temp(&first, &stamp("replacement")));
    assert!(!same_shared_temp(&first, &stamp("alias")));
    fs::set_permissions(tree.path("anchor"), Permissions::from_mode(0o700)).unwrap();
    assert!(!same_shared_temp(&first, &stamp("anchor")));
}

#[test]
fn an_arbitrary_tempdir_alias_cannot_be_a_shared_anchor() {
    let tree = Tree::new();
    tree.link("alias", "/tmp");
    assert_eq!(
        SharedTemp::read(&tree.path("alias"), None),
        Err(fastgate_answer::Refused::NotALabel)
    );
}
