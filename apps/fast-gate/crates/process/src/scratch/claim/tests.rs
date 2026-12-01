//! A placement never leaves a named file the kernel refused to open, with or without a file
//! system that has unnamed files.

use super::*;
use crate::scratch::ROOT_LOCK;
use landlock::{
    ABI, Access, AccessFs, BitFlags, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    RulesetStatus,
};
use std::os::unix::fs::DirBuilderExt;

/// The open of a file system that has no unnamed files, failing with `ERRNO`.
fn refused<const ERRNO: i32>(_: &Path) -> io::Result<File> {
    Err(io::Error::from_raw_os_error(ERRNO))
}

/// Both ways a marker is placed: through an unnamed file, and through the named fallback.
const OPENS: [(&str, OpenUnnamed); 2] = [
    ("unnamed", unnamed),
    ("named fallback", refused::<{ libc::EOPNOTSUPP }>),
];

/// The lock of the root `run` sits in, as every placement holds it.
fn root_lock(run: &Path) -> RootLock {
    RootLock::take(run.parent().expect("root")).expect("root lock")
}

/// Reserves `run` on a thread whose Landlock policy handles `handled` and grants it only on the
/// root's existing lock file, as an outside confinement may: it grants each path it has learned,
/// and a new placement name is never one of them. Only that thread is confined, and it takes the
/// root lock under the policy.
fn reserve_confined(
    run: PathBuf,
    handled: BitFlags<AccessFs>,
    open: OpenUnnamed,
) -> io::Result<()> {
    let root = run.parent().expect("root").to_path_buf();
    drop(RootLock::take(&root).expect("a lock file from earlier runs"));
    std::thread::spawn(move || {
        let handled = handled & AccessFs::from_all(ABI::V1);
        let lock_file = PathFd::new(root.join(ROOT_LOCK)).expect("lock file");
        let granted = handled & AccessFs::from_file(ABI::V1);
        let status = Ruleset::default()
            .handle_access(handled)
            .and_then(|rules| rules.create())
            .and_then(|rules| rules.add_rule(PathBeneath::new(lock_file, granted)))
            .and_then(|rules| rules.restrict_self())
            .expect("Landlock policy");
        assert_eq!(
            status.ruleset,
            RulesetStatus::FullyEnforced,
            "this check needs Landlock, so it cannot pass without it"
        );
        let held = RootLock::take(&root)?;
        Claim::reserve_with(&run, &held, open).map(drop)
    })
    .join()
    .expect("confined thread")
}

fn placing(root: &Path) -> Vec<String> {
    fs::read_dir(root)
        .expect("root")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with(".placing-"))
        .collect()
}

#[test]
fn a_placement_the_kernel_refuses_to_open_leaves_no_named_file() {
    for (way, open) in OPENS {
        for handled in [AccessFs::ReadFile, AccessFs::WriteFile] {
            let root = tempfile::tempdir_in("/dev/shm").expect("root");
            let placed = reserve_confined(root.path().join("refused"), handled.into(), open);
            assert_eq!(
                placing(root.path()),
                Vec::<String>::new(),
                "{way}, {handled:?}: {placed:?}"
            );
        }
    }
}

#[test]
fn a_placement_never_opens_its_file_for_reading() {
    for (way, open) in OPENS {
        let root = tempfile::tempdir_in("/dev/shm").expect("root");
        let run = root.path().join("write-only");
        let placed = reserve_confined(run.clone(), AccessFs::ReadFile.into(), open);
        assert!(placed.is_ok(), "{way}: {placed:?}");
        assert!(marker(&run).expect("marker").is_file(), "{way}");
    }
}

#[test]
fn a_replacement_marker_is_whole_and_leaves_no_placing_file() {
    for (way, open) in OPENS {
        let root = tempfile::tempdir_in("/dev/shm").expect("root");
        let run = root.path().join("bound");
        let held = root_lock(&run);
        let mut claim = Claim::reserve_with(&run, &held, open).expect("reserve");
        assert!(matches!(
            Claim::read(&run)
                .expect("readable")
                .expect("a marker")
                .phase,
            Phase::Reserved
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&run)
            .expect("run folder");
        claim.bind_with(&run, &held, open).expect("bind");
        let read = Claim::read(&run).expect("readable").expect("a marker");
        assert!(matches!(read.phase, Phase::Bound { .. }), "{way}");
        assert_eq!(placing(root.path()), Vec::<String>::new(), "{way}");
    }
}

#[test]
fn every_refusal_of_unnamed_files_falls_back_to_a_named_placement() {
    for open in [
        refused::<{ libc::EOPNOTSUPP }> as OpenUnnamed,
        refused::<{ libc::EISDIR }>,
        refused::<{ libc::EINVAL }>,
    ] {
        let root = tempfile::tempdir_in("/dev/shm").expect("root");
        let run = root.path().join("fallback");
        let held = root_lock(&run);
        Claim::reserve_with(&run, &held, open).expect("placed by the fallback");
        assert!(Claim::read(&run).expect("readable").is_some());
        assert_eq!(placing(root.path()), Vec::<String>::new());
    }
}

#[test]
fn a_new_marker_never_replaces_one_that_exists() {
    for (way, open) in OPENS {
        let root = tempfile::tempdir_in("/dev/shm").expect("root");
        let run = root.path().join("twice");
        let held = root_lock(&run);
        Claim::reserve_with(&run, &held, open).expect("first reservation");
        let second = Claim::reserve_with(&run, &held, open).map(drop);
        assert!(
            second.is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists),
            "{way}"
        );
        assert_eq!(placing(root.path()), Vec::<String>::new(), "{way}");
    }
}

#[test]
fn another_refused_open_names_the_root_and_writes_nothing() {
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    let run = root.path().join("refused");
    let held = root_lock(&run);
    let refused = Claim::reserve_with(&run, &held, refused::<{ libc::EACCES }>).map(drop);
    let why = refused.expect_err("refused").to_string();
    assert!(why.contains(&root.path().display().to_string()), "{why}");
    assert!(why.contains("refused an unnamed file"), "{why}");
    assert!(!marker(&run).expect("marker").exists());
    assert_eq!(placing(root.path()), Vec::<String>::new());
}

#[test]
fn a_placement_needs_the_lock_of_its_own_root() {
    let one = tempfile::tempdir_in("/dev/shm").expect("one root");
    let other = tempfile::tempdir_in("/dev/shm").expect("other root");
    let held = RootLock::take(other.path()).expect("other lock");
    let refused = Claim::reserve(&one.path().join("run"), &held).map(drop);
    assert!(refused.is_err_and(|e| e.to_string().contains("does not cover")));
    assert_eq!(placing(one.path()), Vec::<String>::new());
}
