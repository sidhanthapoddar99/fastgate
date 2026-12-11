//! A test build keeps to its fixture runtime and never reaches the account's scratch.

use super::*;
use crate::scratch::{RootLock, Scratch, lock::lock_file};

/// The account's two real scratch roots: the runtime one and the temporary folder's fallback.
fn account_roots() -> [PathBuf; 2] {
    [
        crate::isolation::systemd::cgroup::manager::runtime_dir().join("fastgate/scratch"),
        std::env::temp_dir().join(tools_folder()).join("scratch"),
    ]
}

#[test]
fn a_test_build_never_locks_the_accounts_scratch() {
    for root in account_roots() {
        let taken = RootLock::take(&root).map(drop);
        assert!(
            taken.is_err_and(|e| e
                .to_string()
                .contains("never touches the account's scratch")),
            "{}",
            root.display()
        );
        let opened = lock_file(&root.join("some-run/.lock")).map(drop);
        assert!(opened.is_err(), "{}", root.display());
    }
}

#[test]
fn a_capture_takes_its_scratch_from_the_fixture_runtime() {
    let fixture = PathBuf::from(
        std::env::var_os("FG_TEST_RUNTIME").expect("the checkout's Cargo config names one"),
    );
    let run = format!("capture-isolation-{}", std::process::id());
    let scratch = Scratch::for_capture(&run).expect("capture scratch");
    assert!(
        scratch.path().starts_with(&fixture),
        "{} is outside the fixture runtime {}",
        scratch.path().display(),
        fixture.display()
    );
    for root in account_roots() {
        assert!(!scratch.path().starts_with(&root), "{}", root.display());
    }
}

#[test]
fn the_guard_knows_an_account_folder_by_identity_not_spelling() {
    let place = tempfile::tempdir().expect("place");
    let account = place.path().join("account");
    let real = account.join("fastgate");
    std::fs::create_dir_all(&real).expect("account scratch");
    std::fs::create_dir(account.join("other")).expect("a sibling folder");
    std::os::unix::fs::symlink(&account, place.path().join("alias")).expect("alias");
    let accounts = [real.clone()];
    for refused in [
        real.join("scratch"),
        place.path().join("alias/fastgate/scratch"),
        account.join("other/../fastgate/scratch"),
    ] {
        let checked = outside(&refused, &accounts);
        assert!(
            checked.is_err_and(|e| e
                .to_string()
                .contains("never touches the account's scratch")),
            "{}",
            refused.display()
        );
    }
    for allowed in [
        place.path().join("fixture/fastgate/scratch"),
        account.join("fastgate-other/scratch"),
    ] {
        outside(&allowed, &accounts).expect("a fixture's own folder");
    }
}

#[test]
fn a_fixture_runtime_that_is_an_account_folder_is_refused_before_it_is_made() {
    let place = tempfile::tempdir().expect("place");
    let alias = place.path().join("temporary");
    std::os::unix::fs::symlink(std::env::temp_dir(), &alias).expect("alias");
    for refused in [
        crate::isolation::systemd::cgroup::manager::runtime_dir(),
        std::env::temp_dir(),
        alias,
    ] {
        let checked = fixture_only(&refused);
        assert!(
            checked.is_err_and(|e| e.to_string().contains("is the account's own folder")),
            "{}",
            refused.display()
        );
    }
    fixture_only(&place.path().join("runtime")).expect("a fixture's own folder");
}

/// A crate tested alone builds this one with only its own features, so every crate that uses this
/// one must turn the guard on for its tests with a dev-dependency.
#[test]
fn every_crate_that_uses_this_one_turns_the_guard_on_for_its_tests() {
    // Crates sit one folder deep in a group folder: `crates/<group>/<crate>`.
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates folder");
    let manifests: Vec<PathBuf> = std::fs::read_dir(crates)
        .expect("crates")
        .map(|group| group.expect("group").path())
        .filter(|group| group.is_dir())
        .flat_map(|group| std::fs::read_dir(group).expect("group folder"))
        .map(|entry| entry.expect("crate").path().join("Cargo.toml"))
        .filter(|manifest| manifest.is_file())
        .collect();
    let mut users = Vec::new();
    for manifest in manifests {
        let text = std::fs::read_to_string(&manifest).expect("manifest");
        let doc: toml::Table = toml::from_str(&text).expect("a TOML manifest");
        let uses = |table: &str| doc.get(table).and_then(|deps| deps.get("fastgate-exec"));
        if uses("dependencies").is_none() {
            continue;
        }
        let guarded = uses("dev-dependencies")
            .and_then(|dep| dep.get("features"))
            .and_then(|features| features.as_array())
            .is_some_and(|features| features.iter().any(|f| f.as_str() == Some("test-scratch")));
        assert!(
            guarded,
            "{} uses fastgate-exec without `test-scratch` for its tests",
            manifest.display()
        );
        users.push(manifest);
    }
    assert!(
        users
            .iter()
            .any(|manifest| manifest.ends_with("run/Cargo.toml")),
        "found no user of this crate, so the check read nothing: {users:?}"
    );
}
