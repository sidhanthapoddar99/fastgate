use super::{Claimed, Passing};
use crate::fs::link::symlink;
use std::io::Write;

fn claimed() -> (tempfile::TempDir, Claimed) {
    let dir = tempfile::tempdir().expect("temp");
    let folder = Claimed::claim(&dir.path().join("t")).expect("claim");
    (dir, folder)
}

#[test]
fn a_folder_is_claimed_once() {
    let (dir, _folder) = claimed();
    assert!(
        Claimed::claim(&dir.path().join("t")).is_err(),
        "a second claim"
    );
}

#[cfg(unix)]
#[test]
fn a_claimed_folder_is_its_users_alone() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, folder) = claimed();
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
    symlink(&outside, &folder.path().join("link")).expect("link");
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
    symlink(&outside, &folder.path().join("f")).expect("link");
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
    symlink(&outside, &folder.path().join("link.log")).unwrap();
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
fn a_replaced_folder_cannot_be_reopened_by_the_old_claim() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logs");
    let claimed = Claimed::claim(&path).unwrap();
    assert!(Claimed::reopen_claim(&path, claimed.identity()).is_ok());
    std::fs::rename(&path, dir.path().join("previous")).unwrap();
    let _replacement = Claimed::claim(&path).unwrap();
    assert!(Claimed::reopen_claim(&path, claimed.identity()).is_err());
}

#[test]
fn a_passing_folder_goes_unless_something_is_left_in_it() {
    let (_dir, folder) = claimed();
    let [empty, full] = ["empty", "full"].map(|name| folder.claim_child(name).unwrap());
    let paths = [&empty, &full].map(|one| one.path().to_owned());
    full.new_file("kept.log").unwrap();
    drop([empty, full].map(Passing::new));
    assert_eq!(paths.map(|path| path.exists()), [false, true]);
}
