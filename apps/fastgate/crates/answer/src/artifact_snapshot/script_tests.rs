use super::*;
use crate::NoLease;
use crate::settle::settle_tree;
use std::fs;
use std::os::unix::fs::symlink;

fn fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir_all(directory.path().join("out/nested")).unwrap();
    fs::write(directory.path().join("out/nested/generated"), b"bytes").unwrap();
    directory
}

/// Captures the tree once every fixture object has settled, so the capture is a real
/// pre-launch sample and no refusal below can come from a fresh ctime.
fn snapshot(directory: &tempfile::TempDir) -> ArtifactSnapshot {
    settle_tree(directory.path());
    ArtifactSnapshot::capture(directory.path())
        .unwrap()
        .unwrap()
}

#[test]
fn the_build_script_output_tree_binds_each_name_and_file_digest() {
    let directory = fixture();
    let snapshot = snapshot(&directory);
    let contents = snapshot.output_tree(Path::new("out"), &NoLease).unwrap();
    assert_eq!(contents.len(), 3);
    assert_eq!(contents[0].0, Path::new("out"));
    assert!(contents[0].1.is_none());
    assert_eq!(contents[1].0, Path::new("out/nested"));
    assert!(contents[1].1.is_none());
    assert_eq!(contents[2].0, Path::new("out/nested/generated"));
    assert_eq!(
        contents[2].1.as_ref().unwrap().digest(),
        fastgate_tree::Digest::of(b"bytes").as_bytes(),
    );
}

#[test]
fn a_missing_extra_or_rewritten_output_refuses_the_captured_tree() {
    for (mutation, refusal) in [
        ("missing", Refused::Errno(Errno::NOENT)),
        ("extra", Refused::Changed),
        ("rewrite", Refused::Changed),
    ] {
        let directory = fixture();
        let snapshot = snapshot(&directory);
        let file = directory.path().join("out/nested/generated");
        match mutation {
            "missing" => fs::remove_file(file).unwrap(),
            "extra" => fs::write(file.with_file_name("unexpected"), b"new").unwrap(),
            "rewrite" => fs::write(file, b"different").unwrap(),
            _ => unreachable!(),
        }
        // A fresh ctime would refuse as unsettled and hide the refusal this case names.
        settle_tree(directory.path());
        let refused = snapshot.output_tree(Path::new("out"), &NoLease).err();
        assert_eq!(refused, Some(refusal), "{mutation}");
    }
}

#[test]
fn a_link_cannot_hide_an_unbound_output() {
    let directory = fixture();
    let outside = tempfile::NamedTempFile::new().unwrap();
    symlink(outside.path(), directory.path().join("out/linked")).unwrap();
    let snapshot = snapshot(&directory);
    let refused = snapshot.output_tree(Path::new("out"), &NoLease).err();
    assert_eq!(refused, Some(Refused::Incomplete));
}
