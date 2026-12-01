//! A placement never leaves a named file the kernel refused to open.

use super::*;
use landlock::{ABI, Access, AccessFs, BitFlags, Ruleset, RulesetAttr, RulesetStatus};
use std::os::unix::fs::DirBuilderExt;

/// The lock of the root `run` sits in, as every placement holds it.
fn root_lock(run: &Path) -> RootLock {
    RootLock::take(run.parent().expect("root")).expect("root lock")
}

/// Reserves `run` on a thread whose Landlock policy handles `handled` and grants none of it, as a
/// confinement outside fast-gate may. Only that thread is confined.
fn reserve_confined(run: PathBuf, handled: BitFlags<AccessFs>) -> io::Result<()> {
    std::thread::spawn(move || {
        let held = root_lock(&run);
        let status = Ruleset::default()
            .handle_access(handled & AccessFs::from_all(ABI::V1))
            .and_then(|rules| rules.create())
            .and_then(|rules| rules.restrict_self())
            .expect("Landlock policy");
        assert_eq!(
            status.ruleset,
            RulesetStatus::FullyEnforced,
            "this check needs Landlock, so it cannot pass without it"
        );
        Claim::reserve(&run, &held).map(drop)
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
    for handled in [AccessFs::ReadFile, AccessFs::WriteFile] {
        let root = tempfile::tempdir_in("/dev/shm").expect("root");
        let placed = reserve_confined(root.path().join("refused"), handled.into());
        assert_eq!(
            placing(root.path()),
            Vec::<String>::new(),
            "{handled:?}: {placed:?}"
        );
    }
}

#[test]
fn a_placement_never_opens_its_file_for_reading() {
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    let run = root.path().join("write-only");
    reserve_confined(run.clone(), AccessFs::ReadFile.into()).expect("placed without reading");
    assert!(marker(&run).expect("marker").is_file());
}

#[test]
fn a_replacement_marker_is_whole_and_leaves_no_placing_file() {
    let root = tempfile::tempdir_in("/dev/shm").expect("root");
    let run = root.path().join("bound");
    let held = root_lock(&run);
    let mut claim = Claim::reserve(&run, &held).expect("reserve");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&run)
        .expect("run folder");
    claim.bind(&run, &held).expect("bind");
    let read = Claim::read(&run).expect("readable").expect("a marker");
    assert!(matches!(read.phase, Phase::Bound { .. }));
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
