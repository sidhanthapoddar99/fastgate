use super::*;

fn run() -> (tempfile::TempDir, Folder) {
    let dir = tempfile::tempdir().expect("a run folder");
    let run = Folder::claim(&dir.path().join("run")).expect("claimed");
    (dir, run)
}

#[test]
fn a_build_takes_the_threads_of_the_members_that_wait_but_not_of_those_in_use() {
    let (_dir, run) = run();
    let ledger = Ledger::make(&run, "key").expect("ledger");
    for (member, threads) in [("a", 5), ("b", 1), ("c", 1), ("d", 1)] {
        ledger.join(member, threads).expect("joined");
    }
    let seen = Ledger::find(&run, "key").expect("the workers find it");
    assert_eq!(
        seen.idle("a", None).expect("a"),
        Idle {
            own: 5,
            free: 8,
            used: 0
        },
        "every other member waits"
    );
    let a = seen.using("a").expect("a tests");
    assert_eq!(seen.uses("a"), Some(true));
    assert_eq!(
        seen.idle("b", None).expect("b"),
        Idle {
            own: 1,
            free: 3,
            used: 5
        },
        "a's threads run its cases"
    );
    let _a_again = seen
        .using("a")
        .expect_err("one member marks itself only once");
    drop(a);
    ledger.leave("a").expect("a's threads went back");
    ledger.leave("a").expect("leaving twice is harmless");
    assert_eq!(
        seen.idle("b", None).expect("b").free,
        3,
        "a's threads went back to the lease, so no build counts them"
    );
    assert!(seen.idle("a", None).is_err(), "a has left the ledger");
    assert!(seen.idle("stranger", None).is_err(), "not a member");
}

/// A member that waits for its group's build marks itself as using its threads and follows the
/// group: the group's build counts its threads, every other build does not, and the coordinator
/// sees it as still waiting for a build.
#[test]
fn only_the_group_it_follows_counts_a_follower() {
    let (_dir, run) = run();
    let ledger = Ledger::make(&run, "key").expect("ledger");
    for (member, threads) in [("a", 5), ("b", 1), ("c", 2)] {
        ledger.join(member, threads).expect("joined");
    }
    let b_uses = ledger.using("b").expect("b marks itself");
    assert_eq!(ledger.waits("b"), Some(false), "b uses its threads");
    let b_follows = ledger.follows("b", "g1").expect("b follows g1");
    assert_eq!(ledger.waits("b"), Some(true), "b waits for g1's build");
    assert_eq!(ledger.waits("c"), Some(true), "c uses nothing");
    let idle = |group| ledger.idle("a", group).expect("a");
    assert_eq!(idle(Some("g1")).free, 8, "g1's build counts b");
    assert_eq!(idle(Some("g2")).used, 1, "g2's build does not");
    assert_eq!(idle(None).used, 1, "nor does a build of no group");
    drop(b_follows);
    assert_eq!(idle(Some("g1")).used, 1, "b is done following");
    assert_eq!(ledger.waits("b"), Some(false));
    drop(b_uses);
    assert!(
        ledger.follows("b", "../g").is_err(),
        "a group is one plain name"
    );
}

/// A follower may lend its threads once no build of the folder runs, or once the one that runs is
/// its group's, because only such a build may have counted its threads as idle.
#[test]
fn a_follower_settles_once_no_other_groups_build_runs() {
    let (_dir, run) = run();
    let ledger = Ledger::make(&run, "key").expect("ledger");
    assert_eq!(ledger.settled("g1"), Some(true), "no build runs");
    let build = FileLock::try_exclusive(open_lock_file(&ledger.lock()).expect("lock file"))
        .expect("the lock is free");
    assert_eq!(
        ledger.settled("g1"),
        Some(false),
        "a build of no group runs"
    );
    let g2 = ledger.builds("g2").expect("g2 builds");
    assert_eq!(ledger.settled("g1"), Some(false), "g2's build runs");
    assert!(ledger.builds("g2").is_err(), "one build of g2 at a time");
    drop(g2);
    let _g1 = ledger.builds("g1").expect("g1 builds");
    assert_eq!(ledger.settled("g1"), Some(true), "g1's own build runs");
    drop(build);
}

#[test]
fn the_folder_is_building_while_its_lock_is_held() {
    let (_dir, run) = run();
    let ledger = Ledger::make(&run, "key").expect("ledger");
    assert!(!ledger.building());
    let held = FileLock::try_exclusive(open_lock_file(&ledger.lock()).expect("lock file"))
        .expect("the lock is free");
    assert!(ledger.building());
    drop(held);
    assert!(!ledger.building());
}

#[test]
fn a_member_name_is_one_plain_file_name() {
    let (_dir, run) = run();
    let ledger = Ledger::make(&run, "key").expect("ledger");
    for bad in ["", "../x", "a/b", ".hidden", "-x"] {
        assert!(ledger.join(bad, 1).is_err(), "{bad}");
        assert!(ledger.using(bad).is_err(), "{bad}");
    }
    ledger.join("19a-2f-3", 2).expect("a run ID");
    assert_eq!(ledger.idle("19a-2f-3", None).expect("member").own, 2);
}

#[test]
fn a_worker_finds_no_ledger_the_coordinator_did_not_make() {
    let (_dir, run) = run();
    assert!(Ledger::find(&run, "key").is_err());
}

/// Another target's look holds a mark's lock for a moment. An owner that gave up then would fail
/// its whole run.
#[test]
fn an_owner_waits_for_a_look_at_its_mark_to_end() {
    let (_dir, folder) = run();
    let ledger = Ledger::make(&folder, "out").expect("a ledger");
    for (mark, take) in [
        (
            "using-m",
            (&|| ledger.using("m")) as &(dyn Fn() -> _ + Sync),
        ),
        ("follows-g-m", &|| ledger.follows("m", "g")),
        ("building-g", &|| ledger.builds("g")),
    ] {
        let path = ledger.folder.path().join(mark);
        let look = open_lock_file(&path).expect("the mark");
        look.try_lock_shared().expect("a look");
        std::thread::scope(|scope| {
            let taking = scope.spawn(take);
            std::thread::sleep(std::time::Duration::from_millis(50));
            look.unlock().expect("the look ends");
            let taken = taking.join().expect("no panic");
            assert!(taken.is_ok(), "{mark}: {taken:?}");
        });
    }
}
