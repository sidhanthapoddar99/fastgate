//! A home whose folder takes no new file.

use super::tests::located;
use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn a_home_that_takes_no_file_keeps_what_was_there_without_a_word() {
    let dir = tempfile::tempdir().expect("temp");
    let at = located(dir.path());
    let home = Home::open(&at).expect("home");
    keep(&at, "page=Runs\n");
    let mode = |bits| std::fs::Permissions::from_mode(bits);
    std::fs::set_permissions(home.root(), mode(0o500)).expect("read-only");
    let refuses = std::fs::write(home.root().join("probe"), "").is_err();
    keep(&at, "page=Disk\n");
    let now = kept(home.root());
    std::fs::set_permissions(home.root(), mode(0o700)).expect("as before");
    if refuses {
        assert_eq!(now.as_deref(), Some("page=Runs\n"));
    }
}
