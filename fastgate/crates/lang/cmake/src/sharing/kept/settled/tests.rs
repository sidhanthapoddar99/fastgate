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

#[test]
fn a_link_at_the_end_or_behind_another_link_that_moves_is_seen() {
    let dir = tempfile::tempdir().expect("a folder");
    for name in ["a.h", "b.h"] {
        fs::write(dir.path().join(name), name).expect("a header");
    }
    let (x, y) = (dir.path().join("x.h"), dir.path().join("y.h"));
    std::os::unix::fs::symlink("y.h", &x).expect("x.h links to y.h");
    std::os::unix::fs::symlink("a.h", &y).expect("y.h links to a.h");
    let at = moment(dir.path());
    assert!(Settled::since(at).way(&x).is_ok());
    fs::remove_file(&y).expect("y.h goes");
    std::os::unix::fs::symlink("b.h", &y).expect("y.h links to b.h");
    assert!(Settled::since(at).way(&x).is_err());
    let at = moment(dir.path());
    fs::remove_file(&x).expect("x.h goes");
    std::os::unix::fs::symlink("b.h", &x).expect("x.h links to b.h");
    assert!(Settled::since(at).way(&x).is_err());
}

#[test]
fn a_loop_of_links_is_an_answer_too() {
    let dir = tempfile::tempdir().expect("a folder");
    let (x, y) = (dir.path().join("x.h"), dir.path().join("y.h"));
    std::os::unix::fs::symlink("y.h", &x).expect("a link");
    std::os::unix::fs::symlink("x.h", &y).expect("a link back");
    let at = moment(dir.path());
    assert!(Settled::since(at).way(&x).is_err());
}

#[test]
fn a_folder_on_the_way_to_a_file_is_still_listed_when_it_gets_a_new_entry() {
    let dir = tempfile::tempdir().expect("a folder");
    let near = dir.path().join("near");
    fs::create_dir(&near).expect("a folder");
    fs::write(near.join("other.h"), "").expect("a header");
    let at = moment(dir.path());
    let mut settled = Settled::since(at);
    assert!(settled.way(&near.join("other.h")).is_ok());
    fs::write(near.join("x.h"), "").expect("a new header");
    assert!(settled.listing(&near).is_err());
}

#[test]
fn a_linked_folder_pointed_elsewhere_is_no_settled_listing() {
    let dir = tempfile::tempdir().expect("a folder");
    for sub in ["old", "new"] {
        fs::create_dir(dir.path().join(sub)).expect("a folder");
    }
    let link = dir.path().join("near");
    std::os::unix::fs::symlink("old", &link).expect("a link");
    let at = moment(dir.path());
    assert!(Settled::since(at).listing(&link).is_ok());
    fs::remove_file(&link).expect("the link goes");
    std::os::unix::fs::symlink("new", &link).expect("another link");
    assert!(Settled::since(at).listing(&link).is_err());
    assert!(Settled::since(at).listing(&link.join("gone")).is_err());
}
