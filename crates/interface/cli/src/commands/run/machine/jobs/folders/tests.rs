use super::*;
use fastgate_base::fs::flock::{FileLock, open_lock_file};

fn target(name: &str) -> JobId {
    JobId::Target(name.into())
}

fn folders() -> (tempfile::TempDir, Folders, Ledger) {
    let dir = tempfile::tempdir().expect("a run folder");
    let run = Folder::claim(&dir.path().join("run")).expect("claimed");
    let mut folders = Folders::new(run.clone());
    for (name, threads) in [("a", 5), ("b", 2), ("c", 1)] {
        assert!(folders.join(&target(name), "key", name, threads));
    }
    let ledger = Ledger::find(&run, "key").expect("the workers' view");
    (dir, folders, ledger)
}

fn shares(states: &[(&str, TargetShare)]) -> BTreeMap<JobId, TargetShare> {
    states
        .iter()
        .map(|(name, share)| (target(name), share.clone()))
        .collect()
}

/// A retired member keeps funding its folder while another still waits to build, keeps its width
/// while a build that may have counted it runs, and only then goes back to the lease.
#[test]
fn a_retired_member_goes_back_once_no_build_can_count_it() {
    let (_dir, mut folders, ledger) = folders();
    assert_eq!(folders.build_threads(&target("a")), Some(8));
    assert_eq!(folders.build_threads(&target("other")), None);
    let pooled = TargetShare::Pooled { width: 2 };
    let started = TargetShare::Started { width: 1 };
    let testing = TargetShare::Started { width: 5 };
    let now = shares(&[
        ("a", testing.clone()),
        ("b", pooled.clone()),
        ("c", started),
    ]);
    let a = ledger.using("a").expect("a tests on its threads");
    assert!(
        folders.release(&now).is_empty(),
        "c still waits to build, and b's threads fund that build"
    );
    let c = ledger
        .using("c")
        .expect("c marks itself before it waits for its group");
    let follows = ledger
        .follows("c", "group")
        .expect("c follows its group's build");
    assert!(
        folders.release(&now).is_empty(),
        "c still waits for its group's build, which b's threads fund"
    );
    drop(follows);
    assert_eq!(
        ledger.idle("c", None).expect("c").free,
        3,
        "c's build counts b's"
    );
    let build = FileLock::try_exclusive(open_lock_file(&ledger.lock()).expect("lock"))
        .expect("c's build holds the folder's lock");
    assert!(
        folders.release(&now).is_empty(),
        "c's build may have counted b's threads"
    );
    assert_eq!(
        ledger.idle("c", None).expect("c").free,
        1,
        "b left, so no later build counts it"
    );
    assert!(folders.running("key"), "a and c still hold threads");
    drop(build);
    assert_eq!(folders.release(&now), [target("b")]);
    assert!(!folders.holds(&target("b")));
    assert_eq!(
        folders.build_threads(&target("a")),
        Some(6),
        "b's width went back"
    );
    assert!(folders.release(&now).is_empty(), "b goes back once");
    drop((a, c));
}

/// A member whose worker never started, or whose processes may still run, leaves the ledger at
/// once, so no build counts its threads.
#[test]
fn a_member_that_may_not_fund_a_build_leaves_at_once() {
    let (_dir, mut folders, ledger) = folders();
    folders.leave_now(&target("c")).expect("left");
    assert_eq!(ledger.idle("a", None).expect("a").free, 7);
    folders.returned(&target("c"));
    assert!(!folders.holds(&target("c")));
    folders.leave_now(&target("a")).expect("left");
    folders.leave_now(&target("b")).expect("left");
    assert!(!folders.running("key"), "every member left");
    folders
        .leave_now(&target("stranger"))
        .expect("a target in no ledger has nothing to leave");
}
