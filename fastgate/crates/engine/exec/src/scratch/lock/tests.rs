//! The root lock proves only the folder it was taken in.

use super::*;

#[test]
fn a_lock_does_not_cover_a_folder_that_replaced_its_root() {
    let parent = tempfile::tempdir_in("/dev/shm").expect("parent");
    let root = parent.path().join("scratch");
    std::fs::create_dir(&root).expect("root");
    let held = RootLock::take(&root).expect("root lock");
    held.covers(&root).expect("the lock covers its own root");
    std::fs::rename(&root, parent.path().join("moved")).expect("move the root");
    std::fs::create_dir(&root).expect("a new folder at the path");
    let refused = held.covers(&root);
    assert!(refused.is_err_and(|e| e.to_string().contains("does not cover")));
}

#[test]
fn a_pipe_in_the_place_of_a_run_lock_is_refused_at_once() {
    let parent = tempfile::tempdir_in("/dev/shm").expect("parent");
    let path = parent.path().join("run.lock");
    nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).expect("pipe");
    let refused = lock_file(&path).expect_err("a pipe is no lock");
    assert!(
        refused.to_string().contains("not a plain file"),
        "{refused}"
    );
}
