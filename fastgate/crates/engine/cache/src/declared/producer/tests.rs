use super::producer_revisions;
use crate::test_temp::tempdir;
use std::fs;
use std::path::Path;

fn proof(root: &Path, input: &str) -> [u8; 32] {
    producer_revisions(root, [Path::new(input)]).unwrap()
}

#[test]
fn a_literal_file_ignores_siblings_but_not_an_identical_replacement() {
    let dir = tempdir();
    let root = dir.path();
    fs::create_dir(root.join("data")).unwrap();
    let input = root.join("data/seed");
    fs::write(&input, "good").unwrap();
    let before = proof(root, "data/seed");
    fs::write(root.join("data/sibling"), "other").unwrap();
    assert_eq!(proof(root, "data/seed"), before);
    fs::rename(&input, root.join("old")).unwrap();
    fs::write(&input, "good").unwrap();
    assert_ne!(proof(root, "data/seed"), before);
}

#[cfg(unix)]
#[test]
fn a_transient_child_changes_the_folder_and_the_missing_input_parent() {
    let dir = tempdir();
    let root = dir.path();
    let nested = root.join("data/a/b");
    fs::create_dir_all(&nested).unwrap();
    // Ensure creation gets a different write time even on a coarse clock.
    fs::File::open(&nested).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
    let input = "data/a/b/missing/seed";
    let folder = proof(root, "data");
    let absent = proof(root,input);
    let child = root.join(input);
    fs::create_dir(child.parent().unwrap()).unwrap();
    fs::write(&child, "temporary").unwrap();
    fs::remove_file(&child).unwrap();
    fs::remove_dir(child.parent().unwrap()).unwrap();
    assert_ne!(folder, proof(root, "data"));
    assert_ne!(absent, proof(root, input));
}

#[cfg(unix)]
#[test]
fn a_changed_intermediate_link_counts_even_if_the_final_file_did_not_move() {
    use std::os::unix::fs::symlink;
    let dir = tempdir();
    let root = dir.path();
    fs::create_dir(root.join("physical")).unwrap();
    fs::write(root.join("physical/seed"), "good").unwrap();
    symlink("physical", root.join("middle")).unwrap();
    symlink("middle", root.join("alias")).unwrap();
    let old = proof(root, "alias/seed");
    fs::rename(root.join("middle"),root.join("previous")).unwrap();
    symlink("physical", root.join("middle")).unwrap();
    assert_ne!(old,proof(root, "alias/seed"));
}

#[cfg(unix)]
#[test]
fn a_folder_link_protects_its_destination_and_refuses_escape_or_a_loop() {
    use std::os::unix::fs::symlink;
    let dir = tempdir();
    let root = dir.path();
    fs::create_dir(root.join("inputs")).unwrap();
    fs::create_dir(root.join("physical")).unwrap();
    symlink("../physical", root.join("inputs/link")).unwrap();
    let old = proof(root, "inputs");
    fs::write(root.join("physical/seed"), "new").unwrap();
    assert_ne!(old,proof(root, "inputs"));
    for target in ["../../outside", "../.env.private", "bad"] {
        let link = root.join("inputs/bad");
        symlink(target, &link).unwrap();
        assert!(producer_revisions(root,[Path::new("inputs")]).is_err());
        fs::remove_file(link).unwrap();
    }
}

#[test]
fn only_literal_project_paths_can_be_proved() {
    let dir = tempdir();
    for input in ["../data", ".git/HEAD", ".env.local", "src/*.rs", ""] {
        assert!(producer_revisions(dir.path(), [Path::new(input)]).is_err(), "{input}");
    }
}
