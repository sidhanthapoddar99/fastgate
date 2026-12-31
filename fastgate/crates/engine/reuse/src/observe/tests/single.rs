//! Single files: Git can ignore one file in a folder whose other files it lists, so the observer
//! watches that folder for the one name only.

use std::{fs, os::unix::fs::symlink, path::PathBuf};

use super::super::{Gap, Observer, Watched};
use super::support::{put, quiet, read, root, set, settle};

fn arm_files(roots: &[PathBuf], files: &[PathBuf]) -> Observer {
    Observer::arm(Watched {
        roots,
        files,
        prune: &|_| false,
        cache: None,
        listing: None,
    })
}

#[test]
fn a_single_file_is_watched_without_its_folder() {
    let (_dir, root) = root();
    let (one, other, deep) = (root.join("one"), root.join("other"), root.join("sub/deep"));
    for path in [&one, &other, &deep] {
        put(path, "x");
    }
    settle(&[&one, &other, &deep]);
    let observer = arm_files(&[], std::slice::from_ref(&one));
    read(&one);
    read(&other);
    read(&deep);
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&one]));
    assert!(observed.changed.is_empty());
    quiet(&observed);
}

#[test]
fn a_single_file_read_and_replaced_is_changed() {
    let (_dir, root) = root();
    let (one, two) = (root.join("one"), root.join("two"));
    put(&one, "A");
    put(&two, "A");
    settle(&[&one, &two]);
    let observer = arm_files(&[], &[one.clone(), two.clone()]);
    read(&one);
    put(&one, "B");
    read(&two);
    let observed = observer.finish();
    assert_eq!(observed.changed, set(&[&one]));
    assert_eq!(observed.stable, set(&[&two]));
    quiet(&observed);
}

#[test]
fn a_single_file_that_is_missing_a_link_or_a_folder_is_skipped() {
    let (_dir, root) = root();
    let (target, link, folder) = (root.join("target"), root.join("link"), root.join("folder"));
    put(&target, "t");
    symlink(&target, &link).unwrap();
    fs::create_dir(&folder).unwrap();
    settle(&[&target]);
    let observer = arm_files(&[], &[root.join("missing"), link.clone(), folder]);
    read(&link);
    read(&target);
    let observed = observer.finish();
    assert!(observed.stable.is_empty() && observed.changed.is_empty());
    quiet(&observed);
}

#[test]
fn a_single_file_in_a_watched_root_keeps_the_root_listing() {
    let (_dir, root) = root();
    let (one, other) = (root.join("one"), root.join("other"));
    put(&one, "x");
    put(&other, "x");
    settle(&[&one, &other]);
    let observer = arm_files(std::slice::from_ref(&root), std::slice::from_ref(&one));
    read(&one);
    read(&other);
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&one, &other]));
    quiet(&observed);
}

#[test]
fn single_files_past_the_bound_join_the_one_gap() {
    let (_dir, root) = root();
    let files: Vec<PathBuf> = (0..3).map(|n| root.join(format!("f{n}/x"))).collect();
    files.iter().for_each(|file| put(file, "x"));
    settle(&[&files[2]]);
    let watched = Watched {
        roots: &[],
        files: &files,
        prune: &|_| false,
        cache: None,
        listing: None,
    };
    let observer = Observer::arm_bounded(watched, 1);
    files.iter().for_each(|file| read(file));
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&files[0]]));
    assert_eq!(observed.gaps, vec![Gap::TooMany { bound: 1, more: 2 }]);
}
