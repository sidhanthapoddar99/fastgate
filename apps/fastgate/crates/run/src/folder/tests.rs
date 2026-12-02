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
    assert_eq!(folder.read("r"), Ok(None), "none written");
    std::fs::write(folder.path().join("r"), "fresh").expect("write");
    assert_eq!(folder.read("r"), Ok(Some(b"fresh".to_vec())));
    let outside = dir.path().join("outside");
    std::fs::write(&outside, "old").expect("write");
    std::os::unix::fs::symlink(&outside, folder.path().join("link")).expect("link");
    assert!(folder.read("link").is_err(), "a link");
    std::fs::hard_link(&outside, folder.path().join("hard")).expect("link");
    assert!(
        folder.read("hard").is_err(),
        "a second name of a file from elsewhere"
    );
    std::fs::create_dir(folder.path().join("sub")).expect("mkdir");
    assert!(folder.read("sub").is_err(), "not a regular file");
}

#[test]
fn a_write_replaces_a_link_and_never_writes_through_it() {
    let (dir, folder) = claimed();
    let outside = dir.path().join("outside");
    std::fs::write(&outside, "theirs").expect("write");
    std::os::unix::fs::symlink(&outside, folder.path().join("f")).expect("link");
    folder.replace("f", b"ours").expect("replace");
    assert_eq!(std::fs::read_to_string(&outside).expect("read"), "theirs");
    assert_eq!(folder.read("f"), Ok(Some(b"ours".to_vec())));
    folder.remove("f").expect("remove");
    assert_eq!(folder.read("f"), Ok(None));
}

#[test]
fn a_folder_put_in_the_claimed_ones_place_is_refused() {
    let (dir, folder) = claimed();
    std::fs::rename(folder.path(), dir.path().join("moved")).expect("move");
    std::fs::create_dir(folder.path()).expect("mkdir");
    std::fs::write(folder.path().join("r"), "planted").expect("write");
    assert!(folder.read("r").is_err(), "not the folder this run made");
    assert!(
        folder.new_file("log").is_err(),
        "the log uses the same claim"
    );
}

#[test]
fn a_log_can_only_be_created_at_an_unused_name() {
    let (dir, folder) = claimed();
    let outside = dir.path().join("outside");
    std::fs::write(&outside, "keep").unwrap();
    std::os::unix::fs::symlink(&outside, folder.path().join("link.log")).unwrap();
    assert!(folder.new_file("link.log").is_err());
    assert!(folder.new_file("../outside").is_err());
    assert_eq!(std::fs::read_to_string(outside).unwrap(), "keep");

    folder
        .new_file("new.log")
        .unwrap()
        .write_all(b"first")
        .unwrap();
    assert!(folder.new_file("new.log").is_err());
    assert_eq!(folder.read("new.log").unwrap().unwrap(), b"first");
}

#[test]
fn an_invocation_worker_cannot_reopen_a_replaced_report_directory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logs");
    let claimed = Folder::claim(&path).unwrap();
    assert!(Folder::reopen_claim(&path, claimed.identity()).is_ok());
    std::fs::rename(&path, dir.path().join("previous")).unwrap();
    let _replacement = Folder::claim(&path).unwrap();
    assert!(Folder::reopen_claim(&path, claimed.identity()).is_err());
}

/// A test run of this crate alone takes scratch from the fixture runtime, never the account's:
/// the fixture folder is on disk, so scratch is either refused as not tmpfs there, or made there.
#[test]
fn a_test_run_of_this_crate_alone_keeps_scratch_in_the_fixture_runtime() {
    let fixture = std::path::PathBuf::from(
        std::env::var_os("FG_TEST_RUNTIME").expect("the checkout's Cargo config names one"),
    );
    let home = tempfile::tempdir().expect("home");
    let run = format!("run-isolation-{}", std::process::id());
    match Scratch::start(home.path(), &run, &mut Vec::new()) {
        Ok(scratch) => assert!(
            scratch.path().starts_with(&fixture),
            "{}",
            scratch.path().display()
        ),
        Err(fault) => assert!(
            fault.cause.contains(&fixture.display().to_string()),
            "{fault}"
        ),
    }
}
