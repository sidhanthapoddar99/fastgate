//! A narrow include makes the walk visit a folder normally left to its package manager.
use super::*;
use std::os::unix::fs::symlink;

fn installed() -> tempfile::TempDir {
    let repo = fixture();
    let root = repo.path();
    let config = CONFIG.replace(
        "[boundary.ui]",
        "[boundary.ui]\ninclude=['front/node_modules/.bin/keep']\nignore=['front/alias']",
    );
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    fs::write(
        root.join(".gitignore"),
        "/front/node_modules/\n/front/alias\n",
    )
    .unwrap();
    let store = root.join("front/node_modules");
    fs::create_dir_all(store.join(".bin")).unwrap();
    fs::create_dir_all(store.join("oxlint/bin")).unwrap();
    fs::write(store.join(".package-lock.json"), "{}").unwrap();
    fs::write(store.join(".bin/keep"), "included").unwrap();
    fs::write(store.join("oxlint/bin/tool"), "one").unwrap();
    repo
}

#[test]
fn omitted_bin_link_counts_both_its_text_and_the_installed_program() {
    let repo = installed();
    let root = repo.path();
    let store = root.join("front/node_modules");
    let link = store.join(".bin/oxlint");
    symlink("../oxlint/bin/tool", &link).unwrap();
    let key = || scoped(root).unwrap().whole().unwrap().parts();
    let before = key();
    assert_eq!(key(), before);
    fs::write(store.join("oxlint/bin/tool"), "two").unwrap();
    let after = key();
    assert_ne!(after, before);
    fs::remove_file(&link).unwrap();
    symlink("../oxlint/./bin/tool", &link).unwrap();
    assert_ne!(key(), after);
}

#[test]
fn omitted_bin_link_must_not_escape_through_another_link() {
    let repo = installed();
    let root = repo.path();
    let store = root.join("front/node_modules");
    symlink("../../../server/api.go", store.join("oxlint/second")).unwrap();
    symlink("../oxlint/second", store.join(".bin/oxlint")).unwrap();
    let why = scoped(root).err().expect("a link left the scope");
    assert!(
        why.0.contains(".bin/oxlint") && why.0.contains("across a test boundary"),
        "{why:?}"
    );
    fs::remove_file(store.join("oxlint/second")).unwrap();
    assert!(
        scoped(root).is_err(),
        "a dangling link has no verified destination"
    );
}

#[test]
fn omitted_loose_link_may_reach_a_dependency_in_scope() {
    let repo = installed();
    let root = repo.path();
    symlink("../base/util.rs", root.join("front/alias")).unwrap();
    let key = || scoped(root).unwrap().whole().unwrap().parts();
    let first = scoped(root).unwrap();
    assert!(
        first
            .whole()
            .unwrap()
            .ignored_files()
            .contains_key("front/alias")
    );
    let before = first.whole().unwrap().parts();
    fs::write(root.join("base/util.rs"), "changed").unwrap();
    assert_ne!(key(), before);
}
