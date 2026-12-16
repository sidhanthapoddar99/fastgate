//! A target that used another target's build keeps a pass only when that build was of the same files
//! and the same compiler.

pub(super) fn snapshot_fixture(rustc: &str, dir: &std::path::Path) -> super::Snapshot {
    use fastgate_cache::declared::{
        Derived, Listing, Over, Place, Request, collect_shared_verdict,
    };
    use fastgate_workspace::config::load::{Find, LoadOptions, load};
    use std::time::{Duration, Instant};

    let loaded = load(&LoadOptions::files_only(Find::File(
        dir.join("fastgate.toml"),
    )))
    .unwrap();
    let repo = fastgate_workspace::git::Repo::open(&loaded.root).unwrap();
    let req = Request {
        root: &loaded.root,
        cwd: &loaded.root,
        compiled: &loaded.compiled,
        targets: ["a"].into(),
        tools: &[],
        configs: &[],
        search: std::ffi::OsStr::new(""),
        project: &loaded.project,
        around: Default::default(),
        over: Over::Declared,
    };
    let until = Instant::now() + Duration::from_secs(4);
    let indexes = tempfile::tempdir().unwrap();
    let place = Place {
        compiled: &loaded.compiled,
        repo,
        folder: indexes.path().into(),
        exclude: Default::default(),
        hints: Default::default(),
    };
    let listing = Listing::look(std::sync::Arc::new(place), until).unwrap();
    let inputs = collect_shared_verdict(&req, &Derived::default(), &listing, until).unwrap();
    super::Snapshot {
        warning: None,
        files: std::sync::Arc::clone(listing.files()),
        inputs,
        facts: vec![("rustc".into(), rustc.into())],
    }
}

fn assert_shared_refused(
    shared: &crate::contract::SharedBuild,
    before: &super::Snapshot,
    coord: Option<&str>,
    expected: Option<super::SharedChange>,
    must_hold: &str,
    must_not_hold: Option<&str>,
) {
    let (why, change) = super::proof::shared_build_check(shared, before, coord).expect("refused");
    assert_eq!(change, expected, "{why}");
    assert!(why.contains(must_hold), "{why}");
    if let Some(banned) = must_not_hold {
        assert!(!why.contains(banned), "{why}");
    }
}

#[test]
fn shared_build_check_requires_matching_coordinator_digest_and_compiler() {
    use super::SharedChange;
    use super::proof::shared_build_check;
    use crate::contract::SharedBuild;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("fastgate.toml"),
        "[target.a]\nrunner = 'command'\ncommand = ['true']\ncache-inputs = 'declared'\nreads = ['in.txt']\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("in.txt"), "hello\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e.invalid",
            "commit",
            "-qm",
            "init",
        ],
    ] {
        let out = std::process::Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    let snap1 = snapshot_fixture("rustc 1.100.1", dir.path());
    let digest1 = snap1.digest();
    assert_eq!(
        digest1.split_once(':').unwrap().1,
        "b61048c568510a483044da7cda87ab0a222d6e0c99d7429130428f6f2ac1ac09",
        "the toolchain part covers the prefix and the length and bytes of each fact"
    );

    std::thread::sleep(Duration::from_millis(25));
    std::fs::write(dir.path().join("in.txt"), "hello\n").unwrap();
    let snap2 = snapshot_fixture("rustc 1.100.1", dir.path());
    let snap2_other_rustc = snapshot_fixture("rustc 1.100.2", dir.path());
    assert_ne!(digest1, snap2.digest());
    assert_eq!(snap2.inputs_digest(), snap2_other_rustc.inputs_digest());
    assert_ne!(snap2.digest(), snap2_other_rustc.digest());

    let same = SharedBuild {
        compiler: Some("rustc 1.100.1".into()),
    };
    let other = SharedBuild {
        compiler: Some("rustc 1.100.2".into()),
    };
    let unknown = SharedBuild { compiler: None };

    assert_shared_refused(&same, &snap2, None, None, "starting snapshot", None);
    assert_shared_refused(
        &same,
        &snap2,
        Some(&digest1),
        Some(SharedChange::Files),
        "files changed",
        Some("compiler"),
    );
    assert_shared_refused(
        &other,
        &snap2_other_rustc,
        Some(&snap2.digest()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &other,
        &snap2,
        Some(&snap2.digest()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &unknown,
        &snap2,
        Some(&snap2.digest()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &other,
        &snap2,
        Some(&digest1),
        Some(SharedChange::Both),
        "files and compiler changed",
        None,
    );
    assert_eq!(
        shared_build_check(&same, &snap2, Some(&snap2.digest())),
        None
    );
}
