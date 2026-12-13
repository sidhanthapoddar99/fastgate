use super::*;

fn digest(root: &Path, path: &Path) -> Result<[u8; 32], String> {
    read_dir(root, path, SystemTime::now()).map(|look| look.digest)
}

// A look made this long after the fixture's writes sees them as quiet.
#[cfg(unix)]
fn later() -> SystemTime {
    SystemTime::now() + std::time::Duration::from_secs(10)
}

#[test]
fn a_missing_folder_is_an_error_and_empty_subfolders_count() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let watched = root.join("data");
    assert!(digest(root, &watched).is_err(), "a missing folder");
    fs::create_dir(&watched).unwrap();
    let empty = digest(root, &watched).unwrap();

    fs::create_dir(watched.join("emptydir")).unwrap();
    let with_subdir = digest(root, &watched).unwrap();
    assert_ne!(empty, with_subdir);

    fs::write(watched.join("emptydir/a"), b"1").unwrap();
    let with_file = digest(root, &watched).unwrap();
    assert_ne!(with_subdir, with_file);

    fs::write(watched.join("emptydir/a"), b"2").unwrap();
    let edited = digest(root, &watched).unwrap();
    assert_ne!(with_file, edited);
}

#[cfg(unix)]
#[test]
fn symlink_resolution_records_every_hop_and_refuses_escapes_and_loops() {
    use std::os::unix::fs::symlink;

    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("repo");
    fs::create_dir_all(root.join("sch/a")).unwrap();
    fs::write(root.join("sch/a/v.rs"), "ok").unwrap();
    symlink("a", root.join("sch/l1")).unwrap();
    symlink("l1", root.join("sch/l2")).unwrap();

    let resolved = resolve_compiled_links(&root, &root.join("sch/l2/v.rs")).unwrap();
    let canon_root = fastgate_base::path::canonical(&root).unwrap();
    assert_eq!(resolved.path, canon_root.join("sch/a/v.rs"));
    assert_eq!(
        resolved.links,
        vec![
            (canon_root.join("sch/l2"), OsString::from("l1")),
            (canon_root.join("sch/l1"), OsString::from("a")),
        ]
    );

    // Escape outside checkout is refused.
    fs::write(outer.path().join("secret.rs"), "x").unwrap();
    symlink("../../secret.rs", root.join("sch/escape.rs")).unwrap();
    let err = resolve_compiled_links(&root, &root.join("sch/escape.rs")).unwrap_err();
    assert!(err.contains("leaves the checkout"), "{err}");

    // Loop is refused.
    symlink("loop_b", root.join("sch/loop_a")).unwrap();
    symlink("loop_a", root.join("sch/loop_b")).unwrap();
    let err = resolve_compiled_links(&root, &root.join("sch/loop_a")).unwrap_err();
    assert!(err.contains("symlink loop"), "{err}");
}

#[cfg(unix)]
#[test]
fn watched_dir_tracks_linked_subfolders_and_cycles_and_refuses_escapes() {
    use std::os::unix::fs::symlink;

    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("repo");
    fs::create_dir_all(root.join("data")).unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("sub/one"), "1").unwrap();
    symlink("../sub", root.join("data/linked")).unwrap();

    let h1 = digest(&root, &root.join("data")).unwrap();
    fs::write(root.join("sub/two"), "2").unwrap();
    let h2 = digest(&root, &root.join("data")).unwrap();
    assert_ne!(
        h1, h2,
        "file added inside linked subfolder must change hash"
    );

    // A link back to a folder above it adds only its own text.
    symlink("../data", root.join("sub/back")).unwrap();
    let cycle = digest(&root, &root.join("data")).unwrap();
    assert_ne!(cycle, h2);
    fs::write(root.join("data/three"), "3").unwrap();
    assert_ne!(digest(&root, &root.join("data")).unwrap(), cycle);

    // Escape outside checkout is refused.
    fs::create_dir_all(outer.path().join("ext")).unwrap();
    symlink("../../ext", root.join("data/out")).unwrap();
    let err = digest(&root, &root.join("data")).unwrap_err();
    assert!(err.contains("leaves the checkout"), "{err}");
}

/// `/lib` and `/etc/os-release` are links on most systems, and a build may read through them.
#[cfg(unix)]
#[test]
fn a_link_outside_the_checkout_is_one_more_hop() {
    use std::os::unix::fs::symlink;

    let outer = tempfile::tempdir().unwrap();
    let outer = fastgate_base::path::canonical(outer.path()).unwrap();
    let root = outer.join("repo");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(outer.join("usr/lib")).unwrap();
    fs::write(outer.join("usr/lib/libc.so"), "1").unwrap();
    symlink("usr/lib", outer.join("lib")).unwrap();

    let resolved = resolve_compiled_links(&root, &outer.join("lib/libc.so")).unwrap();
    assert_eq!(resolved.path, outer.join("usr/lib/libc.so"));
    assert_eq!(
        resolved.links,
        [(outer.join("lib"), OsString::from("usr/lib"))]
    );
}

/// A parent of the path may be a file, as `.git` is in a linked worktree.
#[test]
fn a_path_below_a_file_is_absent() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    fs::write(root.join(".git"), "gitdir: elsewhere\n").unwrap();
    let head = root.join(".git/HEAD");
    assert_eq!(resolve_compiled_links(&root, &head).unwrap().path, head);
    assert_eq!(read_file(&head, SystemTime::now()).unwrap(), (None, None));
}

/// A quiet file or folder is not read again, and any change to it makes the bytes count again.
#[cfg(unix)]
#[test]
fn a_memo_stands_for_the_bytes_until_an_entry_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let watched = root.join("data");
    let file = watched.join("sub/a");
    fs::create_dir_all(watched.join("sub")).unwrap();
    fs::write(&file, "1").unwrap();

    let folder = read_dir(&root, &watched, later()).unwrap().memo.unwrap();
    let (_, memo) = read_file(&file, later()).unwrap();
    let memo = memo.unwrap();
    let hint = [42; 32];
    let look = || {
        (
            capture_compiled_dir(&root, &watched, Some((&folder, hint)), later()).unwrap(),
            capture_compiled_bytes(&file, Some((&memo, hint)), later()).unwrap(),
        )
    };
    let (dir_look, file_look) = look();
    assert_eq!((dir_look.digest, file_look.digest), (hint, hint));

    let before = fs::metadata(&file).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&file, "2").unwrap();
    let options = fs::OpenOptions::new().write(true).open(&file).unwrap();
    options.set_modified(before).unwrap();
    let (dir_look, file_look) = look();
    assert_ne!(dir_look.digest, hint);
    assert_ne!(file_look.digest, hint);

    // A file this new may change again within one timestamp, so it keeps no memo.
    let fresh = read_dir(&root, &watched, SystemTime::now()).unwrap();
    assert_eq!(fresh.memo, None);
}
