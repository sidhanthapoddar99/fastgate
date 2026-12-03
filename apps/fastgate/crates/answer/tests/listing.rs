use crate::common::Tree;
use fastgate_answer::{Kind, Refused};
use std::path::Path;

#[test]
fn a_portable_listing_does_not_depend_on_creation_order_and_a_raw_one_does() {
    let tree = Tree::new();
    let names = ["alpha", "beta", "gamma", "delta", "epsilon"];
    for name in names {
        tree.write(&format!("first/{name}"), b"x");
    }
    tree.mkdir("first/sub");
    tree.mkdir("second/sub");
    for name in names.iter().rev() {
        tree.write(&format!("second/{name}"), b"x");
    }
    tree.settle("first");
    tree.settle("second");
    let first = tree.root.list(Path::new("first")).unwrap();
    let second = tree.root.list(Path::new("second")).unwrap();

    assert_eq!(first.portable(), second.portable());
    let portable: Vec<_> = first
        .portable()
        .iter()
        .map(|(name, kind)| (String::from_utf8_lossy(name).into_owned(), *kind))
        .collect();
    assert_eq!(portable[0], ("alpha".into(), Some(Kind::File)));
    assert_eq!(portable[4], ("gamma".into(), Some(Kind::File)));
    assert_eq!(portable[5], ("sub".into(), Some(Kind::Directory)));
    assert_eq!(portable.len(), 6, "no `.` or `..`");

    assert_ne!(first.raw(), second.raw(), "inode numbers and order differ");
    assert!(first.raw().iter().any(|entry| entry.name() == b"."));
    assert_eq!(first.stamp(), &tree.root.stat(Path::new("first")).unwrap());
}

#[test]
fn a_listing_reads_only_directories() {
    let tree = Tree::new();
    tree.write("file", b"x");
    tree.link("dir-link", ".");
    assert_eq!(
        tree.root.list(Path::new("file")),
        Err(Refused::Errno(rustix::io::Errno::NOTDIR))
    );
    assert_eq!(
        tree.root.list(Path::new("dir-link")),
        Err(Refused::Errno(rustix::io::Errno::LOOP))
    );
}
