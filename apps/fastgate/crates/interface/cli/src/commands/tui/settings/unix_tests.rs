//! The settings file's Unix mode and link rules.

use super::tests::home;
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

#[test]
fn saving_keeps_comments_other_keys_and_the_files_mode_and_a_new_file_is_private() {
    let dir = tempfile::tempdir().expect("temp");
    let home = home(dir.path());
    let file = home.root().join("tui.toml");
    save_theme(&home, "dark").expect("saved");
    let mode = |f: &Path| std::fs::metadata(f).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600, "a new file is private");
    std::fs::write(&file, "# mine\nlater-key = 3\ntheme = \"dark\"\n").expect("write");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).expect("chmod");
    save_theme(&home, "green").expect("saved");
    let text = std::fs::read_to_string(&file).expect("text");
    assert_eq!(text, "# mine\nlater-key = 3\ntheme = \"green\"\n");
    assert_eq!(mode(&file), 0o640, "the file's mode is kept");
    assert_eq!(
        saved_theme(home.root()).expect("read").as_deref(),
        Some("green")
    );
}

#[test]
fn a_link_is_refused_and_never_replaced() {
    let dir = tempfile::tempdir().expect("temp");
    let home = home(dir.path());
    let target = dir.path().join("elsewhere.toml");
    std::fs::write(&target, "theme = \"blue\"\n").expect("write");
    let file = home.root().join("tui.toml");
    std::os::unix::fs::symlink(&target, &file).expect("link");
    assert!(saved_theme(home.root()).is_err());
    assert!(save_theme(&home, "grey").is_err());
    assert!(std::fs::symlink_metadata(&file).expect("meta").is_symlink());
    assert_eq!(
        std::fs::read_to_string(&target).expect("text"),
        "theme = \"blue\"\n"
    );
}
