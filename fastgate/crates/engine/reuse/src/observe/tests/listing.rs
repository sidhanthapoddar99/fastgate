//! Tests for pre-collected folder listings (A1) and dual inotify queues (A2).

use std::{fs, os::unix::fs::MetadataExt};

use rustix::fs::inotify::{self, CreateFlags};

use super::super::{FOLDERS, Listing, Observer, Watched, linux::Armed, table::Table, walk::walk};
use super::support::{arm, put, quiet, read, root, set, settle};

/// A second walk lists the same tree after the first observer has drained
/// its own events. Only the first observer should report these listings.
#[test]
fn a_later_walk_is_a_real_listing_to_an_already_armed_observer() {
    let (_dir, root) = root();
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    let first = arm(&root);
    let second = arm(&root);
    let second = second.finish();
    let first = first.finish();
    quiet(&first);
    quiet(&second);
    assert!(second.listed.is_empty(), "{second:?}");
    assert_eq!(first.listed, set(&[&root, &sub]));
}

#[test]
fn handed_listing_skips_read_dir_so_peer_watch_sees_nothing_listed() {
    let (_dir, root) = root();
    let (a, b) = (root.join("sub_a/file.txt"), root.join("sub_b/file.txt"));
    put(&a, "a");
    put(&b, "b");
    settle(&[&root, &root.join("sub_a"), &root.join("sub_b"), &a, &b]);

    let listing = Listing::collect(std::slice::from_ref(&root), &|_| false, None, FOLDERS)
        .expect("listing collected");
    let bytes = listing.to_bytes().expect("encoded");
    let decoded = Listing::from_bytes(&bytes).expect("decoded");

    let watch_a = arm(&root);
    let watch_b = Observer::arm(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: Some(&decoded),
    });
    read(&a);
    let observed_b = watch_b.finish();
    let observed_a = watch_a.finish();

    assert!(
        observed_a.listed.is_empty(),
        "peer watch saw folders listed: {:?}",
        observed_a.listed
    );
    quiet(&observed_a);
    assert_eq!(observed_b.stable, set(&[&a]));
    quiet(&observed_b);
}

#[test]
fn file_created_after_listing_and_before_watch_is_never_came() {
    let (_dir, root) = root();
    let sub = root.join("sub");
    let old = sub.join("old.txt");
    put(&old, "old");
    settle(&[&root, &sub, &old]);

    let listing = Listing::collect(std::slice::from_ref(&root), &|_| false, None, FOLDERS)
        .expect("listing collected");

    let added = sub.join("added.txt");
    put(&added, "new");
    let observer = Observer::arm(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: Some(&listing),
    });
    read(&added);
    let observed = observer.finish();

    assert!(
        observed.stable.contains(&added) || observed.changed.contains(&added),
        "file made before watch must count as existing: {observed:?}"
    );
    assert!(
        !observed.came.contains(&added),
        "file made before watch must never be came: {observed:?}"
    );
    quiet(&observed);
}

#[test]
fn folder_with_change_time_not_before_listing_start_is_listed_again() {
    let (_dir, root) = root();
    let sub = root.join("sub");
    let file = sub.join("a.txt");
    put(&file, "a");
    settle(&[&root, &sub, &file]);

    let mut listing = Listing::collect(std::slice::from_ref(&root), &|_| false, None, FOLDERS)
        .expect("listing collected");
    let meta = fs::symlink_metadata(&sub).unwrap();
    // Move listing.before back to `sub`'s exact change time so `sub` is not before listing start.
    listing.set_before((meta.ctime(), meta.ctime_nsec()));

    let watch_a = arm(&root);
    let watch_b = Observer::arm(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: Some(&listing),
    });
    read(&file);
    let observed_b = watch_b.finish();
    let observed_a = watch_a.finish();

    assert!(
        observed_a.listed.contains(&sub),
        "same-tick folder must be listed again: {:?}",
        observed_a.listed
    );
    assert_eq!(observed_b.stable, set(&[&file]));
    quiet(&observed_b);
}

#[test]
fn two_queues_watch_both_folders_and_keep_folder_event_order() {
    let (_dir, root) = root();
    let (one, two) = (root.join("one/f1.txt"), root.join("two/f2.txt"));
    put(&one, "1");
    put(&two, "2");
    settle(&[&root, &root.join("one"), &root.join("two"), &one, &two]);

    // Verify walk distributes folders across both queues with overlapping descriptors.
    let q0 = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
    let q1 = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
    let watched = Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    };
    let (mut table, mut gaps) = (Table::default(), Vec::new());
    walk(&[q0, q1], &watched, FOLDERS, &mut table, &mut gaps);
    assert!(gaps.is_empty(), "{gaps:?}");
    assert!(table.folders.keys().any(|k| k.queue == 0));
    assert!(table.folders.keys().any(|k| k.queue == 1));

    // Verify Armed uses two queues end-to-end and keeps create+remove ordered per folder.
    let armed = Armed::arm(watched, FOLDERS, false);
    assert_eq!(armed.queues(), 2, "ordinary watch should open two queues");
    read(&one);
    read(&two);
    for dir in [root.join("one"), root.join("two")] {
        let scratch = dir.join("scratch.tmp");
        put(&scratch, "tmp");
        fs::remove_file(&scratch).unwrap();
    }
    let observed = armed.finish();
    assert_eq!(observed.stable, set(&[&one, &two]));
    assert!(
        observed.came.is_empty(),
        "removed file stayed in came: {:?}",
        observed.came
    );
    quiet(&observed);
}

#[test]
fn listing_rejects_damaged_or_oversized_bytes() {
    let (_dir, root) = root();
    put(&root.join("a.txt"), "a");
    let listing = Listing::collect(std::slice::from_ref(&root), &|_| false, None, FOLDERS)
        .expect("listing collected");
    let bytes = listing.to_bytes().expect("encoded");
    assert!(listing.to_bytes_bounded(bytes.len() - 1).is_none());
    assert!(Listing::from_bytes(&bytes[..bytes.len() - 1]).is_none());
    let mut bad_magic = bytes.clone();
    bad_magic[0] ^= 0xff;
    assert!(Listing::from_bytes(&bad_magic).is_none());
    let mut trailing = bytes;
    trailing.push(0);
    assert!(Listing::from_bytes(&trailing).is_none());
}
