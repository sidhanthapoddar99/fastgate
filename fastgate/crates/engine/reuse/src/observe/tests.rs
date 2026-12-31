use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::fs::{FileExt, PermissionsExt, symlink},
    path::PathBuf,
};

use rustix::{
    fs::inotify::{self, CreateFlags, ReadFlags},
    time::{ClockId, clock_gettime},
};

use super::{
    FOLDERS, Gap, Observed, Observer, Watched, linux::before_now, table::Table, walk::walk,
};

mod listing;
mod marked;
mod replace;
mod single;
mod support;
mod wide;

use support::{arm, put, quiet, read, root, set, settle, stamp};

#[test]
fn read_of_unchanged_file_is_stable() {
    let (_dir, root) = root();
    let a = root.join("a");
    put(&a, "a");
    settle(&[&a]);
    let observer = arm(&root);
    read(&a);
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&a]));
    assert!(observed.changed.is_empty());
    quiet(&observed);
}

#[test]
fn a_new_name_is_told_while_it_stays() {
    let (_dir, root) = root();
    let kept = root.join("kept");
    put(&kept, "a");
    settle(&[&kept]);
    let observer = arm(&root);
    put(&root.join("new"), "a");
    put(&root.join("scratch"), "a");
    fs::remove_file(root.join("scratch")).unwrap();
    put(&root.join("part"), "a");
    fs::rename(root.join("part"), &kept).unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    let observed = observer.finish();
    assert_eq!(
        observed.came,
        set(&[&root.join("new"), &root.join("folder")])
    );
    assert!(observed.stable.is_empty() && observed.changed.is_empty());
    quiet(&observed);
}

#[test]
fn open_without_read_is_stable() {
    let (_dir, root) = root();
    let a = root.join("a");
    put(&a, "a");
    settle(&[&a]);
    let observer = arm(&root);
    drop(OpenOptions::new().read(true).write(true).open(&a).unwrap());
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&a]));
    assert!(observed.changed.is_empty());
    quiet(&observed);
}

#[test]
fn read_then_swap_and_restore_is_changed() {
    let (_dir, root) = root();
    let a = root.join("a");
    put(&a, "A");
    settle(&[&a]);
    let observer = arm(&root);
    read(&a);
    put(&a, "B");
    read(&a);
    put(&a, "A");
    let observed = observer.finish();
    assert_eq!(observed.changed, set(&[&a]));
    assert!(observed.stable.is_empty());
    quiet(&observed);
}

#[test]
fn swap_before_first_read_then_restore_is_changed() {
    let (_dir, root) = root();
    let a = root.join("a");
    put(&a, "A");
    settle(&[&a]);
    let observer = arm(&root);
    put(&a, "B");
    read(&a);
    put(&a, "A");
    let observed = observer.finish();
    assert_eq!(observed.changed, set(&[&a]));
    assert!(observed.stable.is_empty());
}

#[test]
fn write_only_is_neither() {
    let (_dir, root) = root();
    let report = root.join("junit.xml");
    put(&report, "old");
    settle(&[&report]);
    let observer = arm(&root);
    put(&report, "new");
    let observed = observer.finish();
    assert!(observed.stable.is_empty() && observed.changed.is_empty());
    quiet(&observed);
}

#[test]
fn new_files_are_neither() {
    let (_dir, root) = root();
    let observer = arm(&root);
    let (gone, kept) = (root.join("gone"), root.join("kept"));
    put(&gone, "scratch");
    read(&gone);
    fs::remove_file(&gone).unwrap();
    put(&kept, "scratch");
    read(&kept);
    let observed = observer.finish();
    assert!(observed.stable.is_empty() && observed.changed.is_empty());
    quiet(&observed);
}

#[test]
fn subfolders_are_seen_pruned_and_linked_ones_are_not() {
    let (_dir, root) = root();
    let (_out, outside) = self::root();
    let (seen, pruned, far) = (root.join("sub/x"), root.join("pruned/y"), outside.join("z"));
    put(&seen, "x");
    put(&pruned, "y");
    put(&far, "z");
    symlink(&outside, root.join("link")).unwrap();
    settle(&[&seen, &pruned, &far]);
    let observer = Observer::arm(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|path| path.ends_with("pruned"),
        cache: None,
        listing: None,
    });
    read(&seen);
    read(&pruned);
    read(&root.join("link/z"));
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&seen]));
    quiet(&observed);
}

#[test]
fn hard_links_symbolic_links_and_missing_roots_are_harmless() {
    let (_dir, root) = root();
    let (_out, outside) = self::root();
    let (origin, linked) = (outside.join("h"), root.join("a"));
    put(&origin, "h");
    fs::hard_link(&origin, &linked).unwrap();
    symlink(&linked, root.join("s")).unwrap();
    settle(&[&origin]);
    let roots = [
        root.clone(),
        root.join("missing"),
        root.clone(),
        linked.clone(),
    ];
    let observer = Observer::arm(Watched {
        roots: &roots,
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    });
    read(&linked);
    read(&root.join("s"));
    read(&origin);
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&linked]));
    assert!(observed.changed.is_empty());
    quiet(&observed);
}

#[test]
fn folders_past_the_bound_are_one_gap() {
    let (_dir, root) = root();
    let top = root.join("f");
    let subs: Vec<PathBuf> = (0..5).map(|n| root.join(format!("sub{n}/g"))).collect();
    put(&top, "f");
    subs.iter().for_each(|sub| put(sub, "g"));
    settle(&[&top, &subs[4]]);
    let watched = Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    };
    let observer = Observer::arm_bounded(watched, 3);
    read(&top);
    subs.iter().for_each(|sub| read(sub));
    let observed = observer.finish();
    // The root and two subfolders, in listing order, which the file system chooses.
    assert!(observed.stable.contains(&top));
    assert_eq!(observed.stable.len(), 3, "{:?}", observed.stable);
    assert_eq!(observed.gaps, vec![Gap::TooMany { bound: 3, more: 3 }]);
    assert!(observed.gaps[0].to_string().contains("3 more"));
}

#[test]
fn a_folder_that_opens_only_by_name_is_a_gap_and_others_still_work() {
    let (_dir, root) = root();
    let (locked, open) = (root.join("locked"), root.join("open/f"));
    put(&locked.join("x"), "x");
    put(&open, "f");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&locked).is_ok() {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        eprintln!("skipped: this account reads folders without permission");
        return;
    }
    settle(&[&open]);
    let observe = || {
        let observer = arm(&root);
        read(&open);
        observer.finish()
    };
    let shut = observe();
    assert_eq!(shut.stable, set(&[&open]));
    assert!(
        shut.gaps.is_empty(),
        "nobody here reads in it: {:?}",
        shut.gaps
    );
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o100)).unwrap();
    let observed = observe();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(observed.stable, set(&[&open]));
    assert_eq!(observed.gaps.len(), 1, "{:?}", observed.gaps);
    assert!(matches!(&observed.gaps[0], Gap::Folder { folder, .. } if *folder == locked));
    assert!(
        observed.gaps[0]
            .to_string()
            .contains(&*locked.to_string_lossy())
    );
}

#[test]
fn overflow_is_a_gap_and_earlier_results_stand() {
    let (_dir, root) = root();
    let (a, b) = (root.join("a"), root.join("b"));
    put(&a, "a");
    put(&b, "b");
    settle(&[&a, &b]);
    let before = before_now();
    let inotify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
    let (mut table, mut gaps) = (Table::default(), Vec::new());
    let watched = Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    };
    walk(&[inotify], &watched, FOLDERS, &mut table, &mut gaps);
    let key = *table.folders.keys().next().unwrap();
    table.record(
        key.queue,
        key.wd,
        ReadFlags::OPEN | ReadFlags::ACCESS,
        Some(c"a"),
    );
    table.record(0, -1, ReadFlags::QUEUE_OVERFLOW, None);
    put(&b, "B");
    table.record(key.queue, key.wd, ReadFlags::ACCESS, Some(c"b"));
    let mut observed = Observed {
        before,
        ..Observed::default()
    };
    table.conclude(&mut observed);
    assert_eq!(observed.stable, set(&[&a]));
    assert_eq!(observed.changed, set(&[&b]));
    assert_eq!(observed.gaps.len(), 1);
    assert!(matches!(observed.gaps[0], Gap::Lost(_)));
}

/// Many reads of one file raise no gap. The kernel merges identical events queued back to back,
/// so this does not prove that the reader keeps up; a test that did would race the scheduler.
#[test]
fn many_reads_lose_nothing() {
    let (_dir, root) = root();
    let a = root.join("a");
    put(&a, "abcdefgh");
    settle(&[&a]);
    let observer = arm(&root);
    let file = File::open(&a).unwrap();
    let mut byte = [0_u8; 1];
    for n in 0..40_000_u64 {
        file.read_at(&mut byte, n % 8).unwrap();
    }
    drop(file);
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&a]));
    quiet(&observed);
}

#[test]
fn bound_precedes_arming_and_a_later_change_is_never_stable() {
    let (_dir, root) = root();
    let (read_one, opened) = (root.join("read"), root.join("opened"));
    put(&read_one, "r");
    put(&opened, "o");
    settle(&[&read_one, &opened]);
    let start = stamp(clock_gettime(ClockId::RealtimeCoarse));
    let observer = arm(&root);
    let end = stamp(clock_gettime(ClockId::RealtimeCoarse));
    put(&read_one, "R");
    put(&opened, "O");
    let mut text = String::new();
    File::open(&read_one)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    drop(
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&opened)
            .unwrap(),
    );
    let observed = observer.finish();
    // The bound is the coarse clock's own reading at arming, the clock the kernel stamps with.
    assert!(start <= observed.before && observed.before <= end);
    assert_eq!(observed.changed, set(&[&read_one]));
    assert!(observed.stable.is_empty());
}

#[test]
fn listed_folders_are_seen_without_marking_file_opens_or_scratch() {
    let (_dir, root) = root();
    let (sub, other) = (root.join("sub"), root.join("other"));
    let file = other.join("a.txt");
    fs::create_dir(&sub).unwrap();
    put(&file, "a");
    settle(&[&file]);

    let observer = arm(&root);
    // Reading a file inside `other` must not mark `root` or `other` as listed.
    read(&file);
    // Listing `sub` must mark `sub` as listed, not `root` or `other`.
    let _ = fs::read_dir(&sub).unwrap().count();
    // Creating and listing a scratch folder during the run must not appear in `listed`.
    let scratch = root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let _ = fs::read_dir(&scratch).unwrap().count();
    let observed = observer.finish();

    assert_eq!(observed.stable, set(&[&file]));
    assert_eq!(observed.listed, set(&[&sub]));
    assert!(observed.watched_dirs.contains(&root));
    assert!(observed.watched_dirs.contains(&sub));
    assert!(observed.watched_dirs.contains(&other));
    quiet(&observed);

    // Listing the root folder itself marks `root`.
    let observer = arm(&root);
    let _ = fs::read_dir(&root).unwrap().count();
    let observed = observer.finish();
    assert!(observed.listed.contains(&root));
    quiet(&observed);
}

#[test]
fn opening_a_folder_without_reading_entries_does_not_mark_it_listed() {
    let (_dir, root) = root();
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    let file = sub.join("a.txt");
    put(&file, "a");
    settle(&[&file]);

    let observer = arm(&root);
    // Opening folders without getdents/read_dir (as openat or realpath does) emits OPEN|ISDIR and
    // CLOSE_NOWRITE|ISDIR, never ACCESS|ISDIR, so it must not count as listing them.
    drop(fs::File::open(&root).unwrap());
    drop(fs::File::open(&sub).unwrap());
    read(&file);
    let observed = observer.finish();

    assert_eq!(observed.stable, set(&[&file]));
    assert!(
        observed.listed.is_empty(),
        "opening a folder without reading entries must not mark it listed: {:?}",
        observed.listed
    );
    quiet(&observed);
}

#[test]
fn file_created_during_walk_after_its_folder_is_watched_still_lands_in_came() {
    let (_dir, root) = root();
    let (a, b) = (root.join("a"), root.join("b"));
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let late = a.join("created_during_walk.txt");
    let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
    let watched = Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    };
    let mut table = Table::default();
    let mut observed = Observed {
        before: before_now(),
        ..Observed::default()
    };
    let mut created = false;
    super::walk::walk_with(
        &[fd],
        &watched,
        FOLDERS,
        &mut table,
        &mut observed.gaps,
        &mut |visited| {
            // Once `a` has been watched and listed, create a new file in `a` before the walk
            // finishes, and read it immediately.
            if visited == a && !created {
                put(&late, "fresh");
                read(&late);
                created = true;
            }
        },
    );
    assert!(created, "hook ran for folder `a`");
    table.conclude(&mut observed);
    assert!(
        observed.came.contains(&late) || observed.changed.contains(&late),
        "late file must not slip past arming: {observed:?}"
    );
    assert!(
        observed.listed.is_empty(),
        "walk's own read_dir must not mark folders as listed: {:?}",
        observed.listed
    );
    quiet(&observed);
}

#[test]
fn file_replaced_with_directory_and_opened_is_reported_as_changed() {
    let (_dir, root) = root();
    let target = root.join("was_file");
    put(&target, "old");
    settle(&[&target]);
    let observer = arm(&root);
    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();
    let _ = fs::read_dir(&target).unwrap().count();
    let observed = observer.finish();
    assert_eq!(observed.changed, set(&[&target]));
    assert!(observed.stable.is_empty());
    quiet(&observed);
}

#[test]
fn tree_at_folder_bound_does_not_overflow_queue_during_walk() {
    let (_dir, root) = root();
    // Create 64 branches x 64 leaves = 4,096 subfolders (+ root) right at FOLDERS.
    for i in 0..64 {
        let branch = root.join(format!("b{i:02}"));
        fs::create_dir(&branch).unwrap();
        for j in 0..63 {
            fs::create_dir(branch.join(format!("d{j:02}"))).unwrap();
        }
    }
    let observer = arm(&root);
    let observed = observer.finish();
    assert!(
        !observed.gaps.iter().any(|g| matches!(g, Gap::Lost(_))),
        "walk's own events must not overflow inotify queue: {:?}",
        observed.gaps
    );
    assert!(
        observed.listed.is_empty(),
        "walk's own listing must not mark any folder listed: len={}",
        observed.listed.len()
    );
}
