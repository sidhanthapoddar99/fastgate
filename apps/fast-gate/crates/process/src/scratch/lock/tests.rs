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
