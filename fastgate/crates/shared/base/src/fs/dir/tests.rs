use super::*;
use std::io::Write;

#[test]
fn a_pinned_folder_writes_through_its_handle_after_its_path_is_replaced() {
    let temp = tempfile::tempdir().expect("temp");
    let path = temp.path().join("pinned");
    std::fs::create_dir(&path).expect("dir");
    let dir = Dir::open(&path).expect("open");
    let id = dir.id().expect("id");
    std::fs::rename(&path, temp.path().join("moved")).expect("move away");
    std::fs::create_dir(&path).expect("a successor at the old path");

    dir.create_new(".new")
        .expect("create")
        .write_all(b"x")
        .expect("write");
    dir.rename_new(".new", "entry").expect("place");
    assert!(temp.path().join("moved/entry").is_file());
    assert!(
        !path.join("entry").exists(),
        "the successor is never written"
    );
    assert_eq!(dir.id().expect("id"), id);
    assert_eq!(
        dir.entry_id("entry").expect("entry"),
        crate::fs::file::id_at(&temp.path().join("moved/entry")).expect("id")
    );
    dir.sync().expect("flush");
    dir.remove("entry").expect("remove");
    assert!(!temp.path().join("moved/entry").exists());
}

#[test]
fn only_an_empty_folder_is_removed_as_a_folder() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = Dir::open(temp.path()).expect("open");
    std::fs::create_dir(temp.path().join("full")).expect("dir");
    std::fs::write(temp.path().join("full/file"), b"x").expect("write");
    drop(dir.create_new("file").expect("file"));
    dir.remove_folder("full").expect_err("it holds a file");
    dir.remove_folder("file").expect_err("it is no folder");
    dir.open_in("full")
        .expect("open")
        .remove("file")
        .expect("remove");
    dir.remove_folder("full").expect("empty now");
    assert!(!temp.path().join("full").exists() && temp.path().join("file").exists());
}

#[test]
fn a_taken_name_a_link_and_a_bad_name_are_refused() {
    let temp = tempfile::tempdir().expect("temp");
    let dir = Dir::open(temp.path()).expect("open");
    drop(dir.create_new("a").expect("a"));
    drop(dir.create_new("b").expect("b"));
    let taken = dir.rename_new("a", "b").expect_err("taken");
    assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
    assert!(
        dir.create_new("a").is_err(),
        "an existing name is never opened"
    );
    std::os::unix::fs::symlink(temp.path().join("a"), temp.path().join("l")).expect("link");
    assert!(dir.create_new("l").is_err(), "a link is never followed");
    assert_ne!(
        dir.entry_id("l").expect("the link itself"),
        dir.entry_id("a").expect("a")
    );
    for bad in ["", ".", "..", "x/y"] {
        assert_eq!(
            dir.create_new(bad).expect_err(bad).kind(),
            io::ErrorKind::InvalidInput
        );
    }
    assert!(
        Dir::open(&temp.path().join("l")).is_err(),
        "a link is no folder"
    );
    assert!(
        Dir::open(&temp.path().join("a")).is_err(),
        "a file is no folder"
    );
}
