//! A target that used another target's build keeps a pass only when that build was of the same files
//! and the same compiler.

pub(super) const CONFIG: &str = "[boundary.suite]\npaths = ['in.txt']\n\
    [target.a]\nboundary = 'suite'\nrunner = 'command'\ncommand = ['true']\n\
    cache-inputs = 'declared'\nreads = ['in.txt']\n";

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
    super::Snapshot::new(
        None,
        std::sync::Arc::clone(listing.files()),
        inputs,
        vec![("rustc".into(), rustc.into())],
        listing.outputs(&req).unwrap(),
    )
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

fn checkout() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fastgate_workspace::config::migrate::write_test_project(
        dir.path().join("fastgate.toml"),
        CONFIG,
    )
    .unwrap();
    std::fs::write(dir.path().join("in.txt"), "hello\n").unwrap();
    super::tests::committed_checkout(dir.path());
    dir
}

#[test]
fn a_snapshot_reuses_its_digest_until_a_fixture_adds_an_input() {
    use fastgate_cache::input::{InputKind, declared_input};

    let dir = checkout();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let mut snap = snapshot_fixture("rustc 1.100.1", &root);
    assert!(std::ptr::eq(snap.handoff_key(), snap.handoff_key()));
    let original = snap.handoff_key().to_owned();
    let (inputs, toolchain) = original.split_once(':').unwrap();
    let extra = root.join("extra.txt");
    std::fs::write(&extra, "extra").unwrap();
    snap.include(declared_input(&root, extra, InputKind::Content).unwrap());
    assert_ne!(snap.inputs_digest(), inputs);
    assert_eq!(snap.toolchain_digest(), toolchain);
}

#[test]
fn shared_build_check_requires_matching_coordinator_digest_and_compiler() {
    use super::SharedChange;
    use super::proof::shared_build_check;
    use crate::contract::SharedBuild;
    use std::time::Duration;

    let dir = checkout();
    let snap1 = snapshot_fixture("rustc 1.100.1", dir.path());
    let digest1 = snap1.handoff_key();
    assert_eq!(
        digest1.split_once(':').unwrap().1,
        "b61048c568510a483044da7cda87ab0a222d6e0c99d7429130428f6f2ac1ac09",
        "the toolchain part covers the prefix and the length and bytes of each fact"
    );

    std::thread::sleep(Duration::from_millis(25));
    std::fs::write(dir.path().join("in.txt"), "hello\n").unwrap();
    let snap2 = snapshot_fixture("rustc 1.100.1", dir.path());
    let snap2_other_rustc = snapshot_fixture("rustc 1.100.2", dir.path());
    assert_ne!(digest1, snap2.handoff_key());
    assert_eq!(snap2.inputs_digest(), snap2_other_rustc.inputs_digest());
    assert_ne!(snap2.handoff_key(), snap2_other_rustc.handoff_key());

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
        Some(digest1),
        Some(SharedChange::Files),
        "files changed",
        Some("compiler"),
    );
    assert_shared_refused(
        &other,
        &snap2_other_rustc,
        Some(snap2.handoff_key()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &other,
        &snap2,
        Some(snap2.handoff_key()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &unknown,
        &snap2,
        Some(snap2.handoff_key()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &other,
        &snap2,
        Some(digest1),
        Some(SharedChange::Both),
        "files and compiler changed",
        None,
    );
    assert_eq!(
        shared_build_check(&same, &snap2, Some(snap2.handoff_key())),
        None
    );
}

#[test]
fn fg6034_names_shown_paths_after_leaving_out_protected_ones() {
    use std::path::{Path, PathBuf};
    let shown = |path: &Path| (!path.starts_with("secret")).then(|| path.display().to_string());
    let candidates: Vec<PathBuf> = ["secret/a", "secret/b", "secret/c", "seen.rs"]
        .map(PathBuf::from)
        .into();
    let (files, unnamed) = super::shown_changes(candidates, shown);
    assert_eq!(files, ["seen.rs"]);
    assert_eq!(unnamed, None);
    let (files, unnamed) = super::shown_changes(vec![PathBuf::from("secret/a")], shown);
    assert!(files.is_empty());
    assert_eq!(
        unnamed.as_deref(),
        Some("the names of the changed paths are protected")
    );
    let (_, unnamed) = super::shown_changes(Vec::new(), shown);
    let none = "no path of its key written after the run started was identified";
    assert_eq!(unnamed.as_deref(), Some(none));
}
