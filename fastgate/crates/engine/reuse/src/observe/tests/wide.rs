use std::{fs, path::Path};

use super::super::{Folders, Gap, Observer, Watched, linux::Armed};
use super::support::{put, quiet, read, root, set, settle};

/// A new input lands after the first folder's last setup check. Its first read is
/// invisible to the old table. A later scratch write must not clear that uncertainty.
fn scratch_after_setup(initial_file: bool) {
    use super::super::{Observed, linux::before_now, table::Table, walk::wide};
    use rustix::fs::inotify::{self, CreateFlags};
    let (_dir, root) = root();
    for name in ["a", "b"] {
        fs::create_dir(root.join(name)).unwrap();
        if initial_file {
            put(&root.join(name).join("old"), "old");
        }
    }
    settle(&[&root, &root.join("a"), &root.join("b")]);
    let mut seen = Observed {
        before: before_now(),
        ..Observed::default()
    };
    let fd = inotify::init(CreateFlags::CLOEXEC).unwrap();
    let mut table = Table::default();
    table.wide = true;
    let watched = Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    };
    let dirs = wide::arm(&fd, &watched, 10, &mut table, &mut seen);
    wide::Directory::check(&dirs[..2], "during setup", &mut seen);
    let input = dirs[1].path.join("input");
    put(&input, "generated");
    wide::Directory::check(&dirs[2..], "during setup", &mut seen);
    quiet(&seen);
    let launched = before_now();
    read(&input);
    let clock = tempfile::tempdir().unwrap();
    settle(&[clock.path()]);
    let scratch = dirs[1].path.join("scratch");
    put(&scratch, "temporary");
    assert!(before_now() > launched);
    wide::Directory::check(&dirs, "during the audit", &mut seen);
    assert!(
        matches!(&seen.gaps[..], [Gap::Folder { folder, .. }] if folder == &dirs[1].path),
        "{seen:?}"
    );
}

#[test]
fn scratch_cannot_hide_a_prelaunch_input_in_an_empty_folder() {
    scratch_after_setup(false);
}

#[test]
fn scratch_cannot_hide_a_prelaunch_input_in_a_watched_folder() {
    scratch_after_setup(true);
}

/// The descendant callback runs after its ancestor's listing, before any registration.
fn change_during_walk(replace: bool, marked: bool) {
    let (_dir, root) = root();
    let listed = root.join("listed");
    let input = listed.join("new");
    if marked {
        put(&listed.join("MARK"), "cache");
    }
    fs::create_dir_all(listed.join("a/trigger")).unwrap();
    if replace {
        put(&listed.join("old"), "old");
    }
    settle(&[&listed, &listed.join("a/trigger")]);
    let observer = Observer::arm_wide(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|path| {
            if path.ends_with("trigger") {
                if replace {
                    fs::rename(&listed, root.join("aside")).unwrap();
                }
                put(&input, "input");
                return true;
            }
            false
        },
        cache: Some(super::super::Marker {
            name: "MARK",
            marks: &|folder| folder == listed,
        }),
        listing: None,
    });
    read(&input);
    let seen = observer.finish();
    assert_eq!(seen.marked.contains(Path::new("listed")), marked);
    assert!(
        seen.stable.contains(&input)
            || seen.changed.contains(&input)
            || seen.gaps.iter().any(|g| matches!(g, Gap::Folder { .. })),
        "{seen:?}"
    );
}

#[test]
fn replacing_a_listed_folder_before_launch_cannot_look_complete() {
    change_during_walk(true, false);
}

#[test]
fn filling_an_empty_folder_before_launch_cannot_look_complete() {
    change_during_walk(false, false);
}

#[test]
fn a_new_input_under_a_marked_folder_is_observed_or_reported_as_a_gap() {
    change_during_walk(false, true);
}

fn replace_during_run(which: &str) {
    let (_dir, root) = root();
    let earlier = root.join("earlier");
    let input = root.join("fixtures/current/input");
    put(&earlier, "keep");
    put(&input, "old");
    settle(&[&earlier, &input]);
    let observer = Observer::arm_wide(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    });
    read(&earlier);
    fs::rename(root.join(which), root.join("aside")).unwrap();
    put(&input, "replacement");
    read(&input);
    let seen = observer.finish();
    assert!(seen.stable.contains(&earlier) || seen.changed.contains(&earlier));
    assert!(
        seen.gaps.iter().any(|g| matches!(g, Gap::Folder { .. })),
        "{seen:?}"
    );
}

#[test]
fn replacing_a_watched_leaf_cannot_look_complete() {
    replace_during_run("fixtures/current");
}

#[test]
fn replacing_an_unwatched_parent_cannot_look_complete() {
    replace_during_run("fixtures");
}

/// A read from a walk callback is a deterministic witness for a watch installed too soon.
#[test]
fn the_wide_watch_ignores_its_own_walk_but_catches_the_first_target_read() {
    let (_dir, root) = root();
    let setup = root.join("setup");
    let input = root.join("a/b/input");
    put(&setup, "setup");
    put(&input, "input");
    settle(&[&setup, &input]);
    let watched = Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|path| {
            if path.ends_with("b") {
                read(&setup);
            }
            false
        },
        cache: None,
        listing: None,
    };
    let observer = Observer::arm_wide(watched);
    read(&input);
    let seen = observer.finish();
    quiet(&seen);
    assert_eq!(seen.stable, set(&[&input]));
}

#[test]
fn an_empty_tree_with_only_a_link_needs_no_watches() {
    let (_dir, root) = root();
    fs::create_dir_all(root.join("a/b")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("a/b/link")).unwrap();
    settle(&[&root.join("a/b")]);
    let seen = Observer::arm_wide(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    })
    .finish();
    quiet(&seen);
    assert_eq!(
        seen.roots[Path::new("a")],
        Folders {
            listed: 2,
            ..Folders::default()
        }
    );
    assert_eq!(seen.roots[Path::new("")].watched, 0);
}

#[test]
fn the_cap_counts_only_eligible_folders_and_counts_descendants_past_it() {
    let (_dir, root) = root();
    for file in ["a/b/input", "a/b/c/input", "a/b/c/d/e/input"] {
        put(&root.join(file), "input");
    }
    let watched = Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: None,
        listing: None,
    };
    let observer = Armed::arm(watched, 1, true);
    read(&root.join("a/b/input"));
    let seen = observer.finish();
    assert_eq!(seen.gaps, [Gap::TooMany { bound: 1, more: 2 }]);
    assert_eq!(
        seen.roots[Path::new("a")],
        Folders {
            listed: 5,
            eligible: 3,
            watched: 1
        }
    );
    assert_eq!(seen.stable.union(&seen.changed).count(), 1);
}

#[test]
fn a_folder_lost_before_registration_is_a_gap_even_if_no_watch_was_installed() {
    let (_dir, root) = root();
    let gone = root.join("gone");
    put(&gone.join("input"), "input");
    fs::create_dir_all(gone.join("a/b")).unwrap();
    let watched = Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|path| {
            if path.ends_with("b") {
                fs::remove_dir_all(&gone).unwrap();
                return true;
            }
            false
        },
        cache: None,
        listing: None,
    };
    let seen = Observer::arm_wide(watched).finish();
    assert!(matches!(&seen.gaps[..], [Gap::Folder { folder, .. }] if folder == &gone));
    assert_eq!(
        seen.roots[Path::new("gone")],
        Folders {
            listed: 2,
            eligible: 1,
            watched: 0
        }
    );
}
