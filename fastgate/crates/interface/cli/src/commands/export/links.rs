//! Links in the home: the export never reads through one, wherever it lies, and lists each.

use super::tests::{holds_nothing_planted, made_up, opened, put};
use super::{Place, export};
use std::os::unix::fs::symlink;

#[test]
fn a_link_anywhere_in_the_home_is_listed_and_never_read() {
    let dir = tempfile::tempdir().expect("temp");
    let source = made_up(dir.path());
    let outside = dir.path().join("outside");
    put(&outside.join("secret.txt"), "TEST_ONLY_LINKED\n");
    let tui = source.home.join("tui.toml");
    std::fs::remove_file(&tui).expect("tui");
    symlink(outside.join("secret.txt"), &tui).expect("a linked tui.toml");
    let logs = source.home.join("logs/acme-shop-1a2b3c4d5e6f-0f0f0f0f0f0f");
    symlink(&outside, logs.join("linked-folder")).expect("a linked folder");
    symlink(outside.join("secret.txt"), logs.join("linked.log")).expect("a linked file");
    let exported = export(
        &source,
        &Place::given(dir.path().to_path_buf()),
        &mut |_| {},
    )
    .expect("exported");
    let files = opened(&exported.path);
    holds_nothing_planted(&files, &dir.path().display().to_string());
    let manifest = &files
        .iter()
        .find(|(n, _)| n == "manifest.json")
        .expect("a manifest")
        .1;
    for listed in [
        "settings/home/tui.toml",
        "run-logs/logs/project-1/linked-folder",
        "run-logs/logs/project-1/linked.log",
    ] {
        assert!(manifest.contains(listed), "{listed} in {manifest}");
    }
}
