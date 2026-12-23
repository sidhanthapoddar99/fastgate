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
            .ignored()
            .counted()
            .contains_key("front/alias")
    );
    let before = first.whole().unwrap().parts();
    fs::write(root.join("base/util.rs"), "changed").unwrap();
    assert_ne!(key(), before);
}

#[test]
fn an_unlisted_hop_between_identical_launchers_changes_the_key_and_revision() {
    let repo = installed();
    let root = repo.path();
    let store = root.join("front/node_modules");
    for folder in ["left", "right"] {
        let dir = store.join("oxlint").join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("launch.js"), "require('./config.js')").unwrap();
        fs::write(dir.join("config.js"), folder).unwrap();
    }
    for (first, left, right) in [
        ("../oxlint/second", "left/launch.js", "right/launch.js"),
        ("../oxlint/second/launch.js", "left", "right"),
    ] {
        let alias = store.join(".bin/oxlint");
        let hop = store.join("oxlint/second");
        symlink(first, &alias).unwrap();
        symlink(left, &hop).unwrap();
        let swap = |to: &str| {
            fs::remove_file(&hop).unwrap();
            symlink(to, &hop).unwrap();
        };
        let key = |inputs: &RunInputs| inputs.whole().unwrap().parts();
        let before = scoped(root).unwrap();
        let unchanged = scoped(root).unwrap();
        assert_eq!(key(&before), key(&unchanged));
        before.verify_verdict_unchanged(&unchanged, None).unwrap();
        swap(right);
        assert_ne!(key(&before), key(&scoped(root).unwrap()), "{first}");
        swap(left);
        let restored = scoped(root).unwrap();
        assert_eq!(key(&before), key(&restored));
        let why = before
            .verify_verdict_unchanged(&restored, None)
            .unwrap_err();
        assert!(why.0.contains(".bin/oxlint"), "{first}: {why:?}");
        fs::remove_file(alias).unwrap();
        fs::remove_file(hop).unwrap();
    }
}

#[test]
fn a_chain_cannot_leave_the_scope_and_return_to_the_store() {
    let repo = installed();
    let root = repo.path();
    let alias = root.join("front/node_modules/.bin/oxlint");
    symlink("../../../server/back", alias).unwrap();
    symlink(
        "../front/node_modules/oxlint/bin/tool",
        root.join("server/back"),
    )
    .unwrap();
    let why = scoped(root)
        .err()
        .expect("an unverified hop outside the scope");
    assert!(why.0.contains(".bin/oxlint"), "{why:?}");
}
