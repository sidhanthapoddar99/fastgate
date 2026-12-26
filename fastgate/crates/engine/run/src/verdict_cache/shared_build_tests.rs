//! A target that used another target's build keeps a pass only when that build was of the same files
//! and the same compiler.

use fastgate_workspace::config::test_project;
use std::path::Path;

/// Writes the config of a project whose one check `suite.a` counts `in.txt`.
pub(super) fn configure(root: &Path) {
    let suite = "paths: [in.txt]\ncustom:\n  a: { type: test, run: ['true'], reads: [in.txt] }\n";
    test_project::write(root, &[("boundaries/suite.yaml", suite)]);
}

/// The inputs of `suite.a`, narrowed to its boundary as those of every real check are.
pub(super) fn snapshot_fixture(rustc: &str, dir: &Path) -> super::Snapshot {
    use fastgate_cache::declared::{
        Derived, Listing, Place, Request, Sees, collect_shared_verdict,
    };
    use fastgate_workspace::config::load::{Find, LoadOptions, load};
    use std::time::{Duration, Instant};

    let loaded = load(&LoadOptions::files_only(Find::Upward(dir.into()))).unwrap();
    let repo = fastgate_workspace::git::Repo::open(&loaded.root).unwrap();
    let req = Request {
        root: &loaded.root,
        cwd: &loaded.root,
        compiled: &loaded.compiled,
        targets: ["suite.a"].into(),
        tools: &[],
        configs: &[],
        search: std::ffi::OsStr::new(""),
        project: &loaded.project,
        around: Default::default(),
        over: Sees::Folders,
    };
    let until = Instant::now() + Duration::from_secs(30);
    let indexes = tempfile::tempdir().unwrap();
    let place = Place {
        compiled: &loaded.compiled,
        repo,
        folder: indexes.path().into(),
        exclude: Default::default(),
        hints: Default::default(),
    };
    let listing = Listing::look(std::sync::Arc::new(place), until, false).unwrap();
    let outputs = listing.outputs(&req).unwrap();
    let inputs = collect_shared_verdict(&req, &Derived::default(), &listing, until).unwrap();
    let inputs = listing
        .project_inputs(inputs, &req, "suite.a", &outputs, Some(&Default::default()))
        .unwrap();
    super::Snapshot::new(
        None,
        std::sync::Arc::clone(listing.files()),
        inputs,
        vec![("rustc".into(), rustc.into())],
        outputs,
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
    configure(dir.path());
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
    assert!(std::ptr::eq(snap.key(), snap.key()));
    let original = snap.key().to_owned();
    let mut parts = original.split(':');
    let (inputs, toolchain) = (parts.next().unwrap(), parts.next().unwrap());
    let extra = root.join("extra.txt");
    std::fs::write(&extra, "extra").unwrap();
    snap.include(declared_input(&root, extra, InputKind::Content).unwrap());
    assert_ne!(snap.key().split(':').next().unwrap(), inputs);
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
    let digest1 = snap1.key();
    assert_eq!(
        digest1.split(':').nth(1).unwrap(),
        "b61048c568510a483044da7cda87ab0a222d6e0c99d7429130428f6f2ac1ac09",
        "the toolchain part covers the prefix and the length and bytes of each fact"
    );

    std::thread::sleep(Duration::from_millis(25));
    std::fs::write(dir.path().join("in.txt"), "hello\n").unwrap();
    let snap2 = snapshot_fixture("rustc 1.100.1", dir.path());
    let snap2_other_rustc = snapshot_fixture("rustc 1.100.2", dir.path());
    assert_ne!(digest1, snap2.key());
    assert_eq!(
        snap2.strict_inputs_digest(),
        snap2_other_rustc.strict_inputs_digest()
    );
    assert_ne!(snap2.key(), snap2_other_rustc.key());

    let same = SharedBuild {
        compiler: Some("rustc 1.100.1".into()),
        ..SharedBuild::default()
    };
    let other = SharedBuild {
        compiler: Some("rustc 1.100.2".into()),
        ..SharedBuild::default()
    };
    let unknown = SharedBuild::default();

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
        Some(snap2.key()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &other,
        &snap2,
        Some(snap2.key()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &unknown,
        &snap2,
        Some(snap2.key()),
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
    assert_eq!(shared_build_check(&same, &snap2, Some(snap2.key())), None);

    std::fs::remove_file(dir.path().join("in.txt")).unwrap();
    assert_shared_refused(
        &same,
        &snapshot_fixture("rustc 1.100.1", dir.path()),
        Some(snap2.key()),
        Some(SharedChange::Files),
        "files changed",
        Some("compiler"),
    );
}

/// A coordinator key whose files part matches and whose strict part does not differs only in the
/// folders' stamps, which says that a name was made or removed in a folder the target reads.
#[test]
fn fg6034_tells_moved_folders_from_changed_files() {
    use super::SharedChange;
    use super::proof::shared_build_check;
    use crate::contract::SharedBuild;

    let dir = checkout();
    let snap = snapshot_fixture("rustc 1.100.1", dir.path());
    let mut parts = snap.key().split(':');
    let (inputs, toolchain) = (parts.next().unwrap(), parts.next().unwrap());
    let same = SharedBuild {
        compiler: Some("rustc 1.100.1".into()),
        ..SharedBuild::default()
    };
    let folders = format!("{inputs}:{toolchain}:{}", "f".repeat(64));
    let found = shared_build_check(&same, &snap, Some(&folders)).map(|(_, change)| change);
    assert_eq!(found, Some(Some(SharedChange::Folders)));
    let files = format!("{}:{toolchain}:{}", "e".repeat(64), "f".repeat(64));
    let found = shared_build_check(&same, &snap, Some(&files)).map(|(_, change)| change);
    assert_eq!(found, Some(Some(SharedChange::Files)));
}

/// Text of another shape, or with one part damaged, proves nothing of the files, so it neither lets
/// a pass through nor says that only a folder moved.
#[test]
fn an_old_or_a_damaged_coordinator_key_says_that_files_changed() {
    let dir = checkout();
    let snap = snapshot_fixture("rustc 1.100.1", dir.path());
    let (toolchain, strict) = (snap.toolchain_digest(), snap.strict_inputs_digest());
    let same = crate::contract::SharedBuild {
        compiler: Some("rustc 1.100.1".into()),
        ..crate::contract::SharedBuild::default()
    };
    let damaged = [
        String::new(),
        "garbage".to_owned(),
        super::snapshot::handoff(snap.key()).to_owned(),
        format!("{}:garbage", snap.key()),
        format!("{}:", snap.key()),
        format!("garbage:{toolchain}:{strict}"),
    ];
    let said = damaged.map(|key| {
        let found = super::proof::shared_build_check(&same, &snap, Some(&key));
        (key, found.map(|(_, change)| change))
    });
    let files = |(_, change): &(_, _)| *change == Some(Some(super::SharedChange::Files));
    assert!(said.iter().all(files), "{said:#?}");
}

/// Folders merged with files say files; anything merged with the compiler says both.
#[test]
fn moved_folders_merge_into_files_and_with_the_compiler_into_both() {
    use super::SharedChange::*;
    assert_eq!(Folders.merge(Folders), Folders);
    assert_eq!(Folders.merge(Files), Files);
    assert_eq!(Files.merge(Folders), Files);
    assert_eq!(Folders.merge(Compiler), Both);
    assert_eq!(Compiler.merge(Compiler), Compiler);
    assert_eq!(Files.merge(Compiler), Both);
}

#[test]
fn fg6034_names_shown_paths_after_leaving_out_protected_ones() {
    use std::path::PathBuf;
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

#[test]
fn verify_unchanged_rejects_tests_from_change_on_confirmation_only() {
    use crate::language::TestsFrom;
    use fastgate_cache::declared::Outputs;
    use fastgate_workspace::config::load::{Find, LoadOptions, load};

    let dir = checkout();
    let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap();
    let mut before = snapshot_fixture("rustc 1.88.0", dir.path());
    let mut after = snapshot_fixture("rustc 1.88.0", dir.path());
    before.tests_from = Some(TestsFrom::GroupBuild);
    after.tests_from = Some(TestsFrom::OwnBuild);
    let redactor = super::run_redactor(&loaded.config, None);

    // Confirmation look (`verify_confirmed`) must fail when build-folder held state flips.
    let err = before
        .verify_confirmed(&after, &redactor, &|_| None)
        .expect_err("confirmation look must reject a tests_from flip");
    assert_eq!(
        err.0,
        "the build folder changed while this run looked for an earlier result"
    );

    // Post-run store (`verify_unchanged`) may still publish after a fresh build creates the held note,
    // whether or not `outputs` is passed.
    assert!(
        before
            .verify_unchanged(&after, None, &redactor, &|_| None)
            .is_ok(),
        "post-run verification must not depend on whether outputs is Some or None"
    );
    let mut outputs = Outputs::default();
    assert!(
        before
            .verify_unchanged(&after, Some(&mut outputs), &redactor, &|_| None)
            .is_ok(),
        "post-run verification must not reject a fresh build creating a held note"
    );
}
