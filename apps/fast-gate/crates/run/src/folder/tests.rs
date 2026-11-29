use super::*;

fn claimed() -> (tempfile::TempDir, Folder) {
    let dir = tempfile::tempdir().expect("temp");
    let folder = Folder::claim(&dir.path().join("t")).expect("claim");
    (dir, folder)
}

#[test]
fn a_folder_is_claimed_once_and_is_its_users_alone() {
    let (dir, folder) = claimed();
    assert!(
        Folder::claim(&dir.path().join("t")).is_err(),
        "a second claim"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(folder.path())
        .expect("stat")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn a_file_a_child_wrote_is_read_and_every_other_is_refused() {
    let (dir, folder) = claimed();
    let since = folder.checkpoint().expect("launch checkpoint");
    assert_eq!(folder.read("r", Some(since)), Ok(None), "none written");
    std::fs::write(folder.path().join("r"), "fresh").expect("write");
    assert_eq!(folder.read("r", Some(since)), Ok(Some(b"fresh".to_vec())));
    let outside = dir.path().join("outside");
    std::fs::write(&outside, "old").expect("write");
    std::os::unix::fs::symlink(&outside, folder.path().join("link")).expect("link");
    assert!(folder.read("link", None).is_err(), "a link");
    std::fs::hard_link(&outside, folder.path().join("hard")).expect("link");
    assert!(
        folder.read("hard", None).is_err(),
        "a second name of a file from elsewhere"
    );
    std::fs::create_dir(folder.path().join("sub")).expect("mkdir");
    assert!(folder.read("sub", None).is_err(), "not a regular file");
    let stale = folder.path().join("stale");
    std::fs::write(&stale, "old").expect("write");
    std::fs::File::options()
        .write(true)
        .open(&stale)
        .and_then(|f| f.set_modified(since - Duration::from_secs(3600)))
        .expect("stamp");
    assert!(
        folder.read("stale", Some(since)).is_err(),
        "from before the child"
    );
    assert!(
        folder.read("stale", None).is_ok(),
        "fast-gate's own file has no start"
    );
}

#[test]
fn a_write_replaces_a_link_and_never_writes_through_it() {
    let (dir, folder) = claimed();
    let outside = dir.path().join("outside");
    std::fs::write(&outside, "theirs").expect("write");
    std::os::unix::fs::symlink(&outside, folder.path().join("f")).expect("link");
    folder.replace("f", b"ours").expect("replace");
    assert_eq!(std::fs::read_to_string(&outside).expect("read"), "theirs");
    assert_eq!(folder.read("f", None), Ok(Some(b"ours".to_vec())));
    folder.remove("f").expect("remove");
    assert_eq!(folder.read("f", None), Ok(None));
}

#[test]
fn a_folder_put_in_the_claimed_ones_place_is_refused() {
    let (dir, folder) = claimed();
    std::fs::rename(folder.path(), dir.path().join("moved")).expect("move");
    std::fs::create_dir(folder.path()).expect("mkdir");
    std::fs::write(folder.path().join("r"), "planted").expect("write");
    assert!(
        folder.read("r", None).is_err(),
        "not the folder this run made"
    );
}
