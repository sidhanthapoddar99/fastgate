use super::*;
use crate::sharing::store::clock::now;
use std::time::Duration;

fn moment(dir: &Path) -> Time {
    std::thread::sleep(Duration::from_millis(20));
    now(dir).expect("the clock")
}

#[test]
fn a_link_on_the_way_that_moves_is_seen() {
    let dir = tempfile::tempdir().expect("a folder");
    for sub in ["far1", "far2"] {
        fs::create_dir(dir.path().join(sub)).expect("a folder");
        fs::write(dir.path().join(sub).join("x.h"), sub).expect("a header");
    }
    let link = dir.path().join("far");
    std::os::unix::fs::symlink("far1", &link).expect("a link");
    let header = link.join("x.h");
    let at = moment(dir.path());
    assert!(Settled::since(at).way(&header).is_ok());
    fs::remove_file(&link).expect("the link goes");
    std::os::unix::fs::symlink("far2", &link).expect("another link");
    assert!(Settled::since(at).way(&header).is_err());
}

#[test]
fn a_folder_that_gets_a_new_entry_is_seen_and_a_missing_one_asks_above() {
    let dir = tempfile::tempdir().expect("a folder");
    let near = dir.path().join("near");
    fs::create_dir(&near).expect("a folder");
    let at = moment(dir.path());
    assert!(Settled::since(at).listing(&near).is_ok());
    assert!(
        Settled::since(at)
            .listing(&near.join("gone/deeper"))
            .is_ok()
    );
    fs::write(near.join("x.h"), "").expect("a new header");
    assert!(Settled::since(at).listing(&near).is_err());
    assert!(Settled::since(at).listing(&near.join("gone")).is_err());
}

#[test]
fn the_tests_own_folder_is_on_a_local_file_system() {
    let dir = tempfile::tempdir().expect("a folder");
    let dev = std::os::unix::fs::MetadataExt::dev(&fs::metadata(dir.path()).expect("a folder"));
    assert!(
        Settled::since(now(dir.path()).expect("the clock"))
            .local(dir.path(), dev)
            .is_ok()
    );
}
