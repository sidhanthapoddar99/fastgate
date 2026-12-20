//! A walk enters an ignored folder for a boundary's include only where the include could match.

use super::*;
use crate::files::tests::{OnDisk, taken_on_disk};

/// `front/*/vendor/**` reaches below `front/a/vendor` and nowhere else two names under `front`,
/// so the walk never lists inside an installed tree beside it, and the vendored file still counts.
#[test]
fn a_walk_never_lists_an_installed_tree_that_an_include_cannot_reach() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "node_modules/\n/front/a/vendor/\n").unwrap();
    let config = CONFIG.replace(
        "[boundary.ui]",
        "[boundary.ui]\ninclude=['front/*/vendor/**']",
    );
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    for path in [
        "front/a/web/node_modules/pkg/package.json",
        "front/a/web/node_modules/pkg/deep/inner/index.js",
        "front/a/vendor/lib.js",
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "first").unwrap();
    }
    taken_on_disk();
    let parts = scoped(root).unwrap().whole().unwrap().parts();
    let installed = fastgate_base::path::canonical(root).unwrap();
    let installed = installed.join("front/a/web/node_modules/pkg");
    let read: Vec<_> = taken_on_disk()
        .into_iter()
        .filter(|(what, at)| *what == OnDisk::Folder && at.starts_with(&installed))
        .collect();
    assert!(read.is_empty(), "{read:?}");
    fs::write(root.join("front/a/vendor/lib.js"), "second").unwrap();
    assert_ne!(scoped(root).unwrap().whole().unwrap().parts(), parts);
}

/// A character class may hold a `/` in its text, so a route through one is never ruled out by
/// splitting the glob on `/`: an edit to the installed file the include names changes the key, even
/// with the package record unchanged.
#[test]
fn an_include_with_a_character_class_still_counts_an_installed_file() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
    let include = "include=['front/[^/]/node_modules/pkg/index.js']";
    let config = CONFIG.replace("[boundary.ui]", &format!("[boundary.ui]\n{include}"));
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    let package = root.join("front/a/node_modules/pkg");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("package.json"), r#"{"version":"1.0.0"}"#).unwrap();
    fs::write(package.join("index.js"), "first").unwrap();
    let parts = scoped(root).unwrap().whole().unwrap().parts();
    fs::write(package.join("index.js"), "second").unwrap();
    assert_ne!(scoped(root).unwrap().whole().unwrap().parts(), parts);
}
