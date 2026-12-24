//! A test build keeps to its fixture runtime and never reaches the account's scratch.

use super::*;
use crate::scratch::{RootLock, Scratch, lock::lock_file};

/// The account's real scratch roots: in its runtime folder, in the temporary folder's fallback and
/// on each memory disk.
fn account_roots() -> [PathBuf; 4] {
    let [tmp, shm] = memory::MOUNTS.map(|disk| {
        Path::new(disk)
            .join(memory::account_name())
            .join("fastgate/scratch")
    });
    [
        tmp,
        shm,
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

fn folder(mode: u32) -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir_in("/dev/shm").expect("a folder in RAM");
    // Set afterwards, because the umask takes bits away from a folder that is made with them.
    std::fs::set_permissions(folder.path(), PermissionsExt::from_mode(mode)).expect("mode");
    folder
}

#[test]
fn an_account_without_a_private_runtime_folder_uses_the_memory_disk() {
    let (disk, place, open) = (folder(0o700), folder(0o700), folder(0o755));
    let own = disk.path().join(memory::account_name());
    for runtime in [
        &place.path().join("missing"),
        open.path(),
        Path::new("/proc"),
    ] {
        let places = Places {
            runtime: runtime.to_owned(),
            memory: Some(disk.path().to_owned()),
        };
        let root = places.root().expect("the memory disk");
        assert_eq!(root, own.join("fastgate/scratch"));
        for made in [&own, &own.join("fastgate"), &root] {
            in_memory(made).expect("private and in RAM");
        }
        assert!(!runtime.join("fastgate").exists(), "{}", runtime.display());
        assert_eq!(places.roots().last(), Some(root));
    }
}

/// Another account may make a folder by this account's name on the memory disk.
#[test]
fn a_folder_on_the_memory_disk_that_is_not_private_is_neither_used_nor_swept() {
    let (disk, place, open) = (folder(0o700), folder(0o700), folder(0o755));
    let link = disk.path().join(memory::account_name());
    std::os::unix::fs::symlink(open.path(), &link).expect("link");
    let places = Places {
        runtime: place.path().join("missing"),
        memory: Some(disk.path().to_owned()),
    };
    places.root().expect_err("a link in place of the folder");
    assert!(places.roots().all(|root| !root.starts_with(&link)));

    std::fs::remove_file(&link).expect("unlink");
    std::fs::create_dir(&link).expect("folder");
    let open = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&link, open).expect("mode");
    places.root().expect_err("a folder open to others");
    assert!(places.roots().all(|root| !root.starts_with(&link)));
}

#[test]
fn a_private_runtime_folder_comes_before_the_memory_disk() {
    let (disk, runtime) = (folder(0o700), folder(0o700));
    let places = Places {
        runtime: runtime.path().to_owned(),
        memory: Some(disk.path().to_owned()),
    };
    let root = places.root().expect("the runtime folder");
    assert_eq!(root, runtime.path().join("fastgate/scratch"));
    assert!(!disk.path().join(memory::account_name()).exists());
    // A folder that others can enter below a good runtime folder is a fault to tell.
    let open = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&root, open).expect("mode");
    let refused = places.root().expect_err("scratch open to others");
    assert!(
        refused.to_string().contains("fastgate/scratch"),
        "{refused}"
    );
}

#[test]
fn with_no_folder_in_ram_the_refusal_names_both() {
    let place = folder(0o700);
    let runtime = place.path().join("missing");
    let disk = PathBuf::from("/proc");
    let places = Places {
        runtime: runtime.clone(),
        memory: Some(disk),
    };
    let why = places.root().expect_err("no memory disk").to_string();
    assert!(why.contains(&runtime.display().to_string()), "{why}");
    assert!(
        why.contains("/proc must be a private or sticky tmpfs"),
        "{why}"
    );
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
