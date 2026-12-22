use super::*;

fn pool() -> tempfile::TempDir {
    tempfile::tempdir().expect("a pool folder")
}

fn member(dir: &Path, width: usize) -> Member {
    member_until(dir, width, Instant::now() + Duration::from_secs(60))
}

fn member_until(dir: &Path, width: usize, deadline: Instant) -> Member {
    Member::enter(dir.to_owned(), unique_name(), width, deadline).expect("joined")
}

#[test]
fn a_new_member_holds_its_slots_so_nobody_borrows_them() {
    let dir = pool();
    let (a, b) = (member(dir.path(), 2), member(dir.path(), 1));
    assert_eq!(a.width(), 2);
    assert!(a.shares());
    assert!(b.borrow().is_none(), "a builds or lists on its own slots");
    a.give(1);
    let lent = b.borrow().expect("a lends slot 1");
    assert!(b.usable(&lent));
    assert!(
        b.borrow().is_none(),
        "slot 0 is still a's and slot 1 is taken"
    );
}

/// Another target's look holds a file's lock for a moment. A member that gave up then would run
/// alone, on its own width only, for the whole run.
#[test]
fn a_member_that_joins_waits_for_anothers_look_at_each_of_its_files() {
    for file in ["busy", "member", "slot-0", "slot-1"] {
        let dir = pool();
        let path = dir.path().join(format!("new.{file}"));
        let look = FileLock::exclusive(open_lock_file(&path).expect("file")).expect("look");
        std::thread::scope(|scope| {
            let deadline = Instant::now() + Duration::from_secs(60);
            let at = dir.path().to_owned();
            let joining = scope.spawn(move || Member::enter(at, "new".into(), 2, deadline));
            std::thread::sleep(Duration::from_millis(50));
            drop(look);
            let joined = joining.join().expect("join");
            assert!(joined.is_some(), "a look at `{file}` kept the member out");
        });
    }
}

/// A member's slots exist one by one while it joins. None is lent before it holds them all.
#[test]
fn a_member_that_still_joins_lends_nothing() {
    let dir = pool();
    let path = dir.path().join("new.slot-1");
    let look = FileLock::exclusive(open_lock_file(&path).expect("file")).expect("look");
    std::thread::scope(|scope| {
        let deadline = Instant::now() + Duration::from_secs(60);
        let at = dir.path().to_owned();
        let joining = scope.spawn(move || Member::enter(at, "new".into(), 2, deadline));
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !lends(dir.path(), "new"),
            "its second slot is not its own yet"
        );
        drop(look);
        assert!(joining.join().expect("join").is_some());
    });
}

#[test]
fn a_member_that_wants_a_slot_lends_nothing() {
    let dir = pool();
    let (a, b) = (member(dir.path(), 1), member(dir.path(), 1));
    a.give_all();
    let lent = b.borrow().expect("an idle member lends");
    a.wants(true);
    assert!(
        !b.usable(&lent),
        "no case starts on it once a has one waiting"
    );
    drop(lent);
    assert!(b.borrow().is_none());
    a.wants(false);
    assert!(b.borrow().is_some());
}

#[test]
fn a_member_taking_its_slot_back_lets_no_new_case_start_on_it() {
    let dir = pool();
    let (a, b, c) = (
        member(dir.path(), 1),
        member(dir.path(), 1),
        member(dir.path(), 1),
    );
    a.give_all();
    let lent = b.borrow().expect("lent");
    assert!(b.usable(&lent));
    std::thread::scope(|scope| {
        let taking = scope.spawn(|| a.take_all());
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !b.usable(&lent),
            "the borrower starts no further case on a slot its owner takes back"
        );
        assert_eq!(
            c.linger(|| false),
            Duration::ZERO,
            "a member taking its own slots back borrows none, so nobody stays to lend it one"
        );
        drop(lent);
        assert!(taking.join().expect("taker"));
    });
    // `c` lent its slot when it looked; it takes it back so only a's slot is in question.
    assert!(c.take_all());
    assert!(b.borrow().is_none(), "the slot is a's again");
    a.give_all();
    assert!(
        b.borrow().is_some(),
        "a lends again once it has taken its slot back"
    );
}

#[test]
fn a_member_takes_its_slot_back_once_the_lent_case_ends() {
    let dir = pool();
    let (a, b) = (member(dir.path(), 1), member(dir.path(), 1));
    a.give(0);
    let lent = b.borrow().expect("lent");
    std::thread::scope(|scope| {
        let taking = scope.spawn(|| a.take(0));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!taking.is_finished(), "the borrowed case still runs on it");
        drop(lent);
        assert!(taking.join().expect("taker"));
    });
    assert!(b.borrow().is_none(), "the slot is a's again");
}

#[test]
fn a_member_goes_on_with_the_first_slot_that_is_back() {
    let dir = pool();
    let owner = member(dir.path(), 2);
    let other = member(dir.path(), 1);
    owner.give_all();
    let borrowed = other.borrow().expect("a lent slot");
    let ready = owner.take_any().expect("a slot");
    assert_eq!(ready.width, 1, "one of the two still runs a case");
    assert!(ready._lent.is_none(), "it is the owner's");
    drop(borrowed);
    assert!(
        owner.borrow().is_some(),
        "the other is free for its owner like any slot of the pool"
    );
    assert_eq!(owner.take_any().map(|ready| ready.width), Some(2));
}

/// Its only slot runs a long case of another member, which has a slot free meanwhile.
#[test]
fn a_member_whose_slots_are_all_in_use_goes_on_on_the_free_slot_of_another() {
    let dir = pool();
    let (owner, other) = (member(dir.path(), 1), member(dir.path(), 1));
    owner.give_all();
    let _long = other.borrow().expect("a lent slot");
    other.give_all();
    let ready = owner.take_any().expect("a slot");
    assert_eq!(ready.width, 1);
    assert!(ready._lent.is_some_and(|slot| owner.usable(&slot)));
}

/// A member's own case on its own lent slot makes room as soon as the member takes a slot back.
#[test]
fn a_member_that_takes_a_slot_back_starts_no_case_of_its_own_on_its_lent_slots() {
    let dir = pool();
    let owner = member(dir.path(), 1);
    owner.give_all();
    let early = owner.borrow().expect("its own lent slot");
    assert!(owner.usable(&early));
    std::thread::scope(|scope| {
        let taking = scope.spawn(|| owner.take(0));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!owner.usable(&early));
        assert!(owner.borrow().is_none());
        drop(early);
        assert!(taking.join().expect("taker"));
    });
}

/// The case on the lent slot takes longer than the owner may take in all. That time is the
/// borrower's, and the borrower's own limit ends it.
#[test]
fn a_wait_for_a_slot_is_no_part_of_the_members_own_time() {
    let dir = pool();
    let owner = member_until(dir.path(), 1, Instant::now() + Duration::from_millis(700));
    let other = member(dir.path(), 1);
    owner.give(0);
    let lent = other.borrow().expect("lent");
    std::thread::scope(|scope| {
        let taking = scope.spawn(|| owner.take(0));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!taking.is_finished(), "it still waits");
        drop(lent);
        assert!(taking.join().expect("taker"));
    });
}

#[test]
fn a_leaving_member_waits_for_its_lent_slots_and_lends_no_more() {
    let dir = pool();
    let (a, b) = (member(dir.path(), 2), member(dir.path(), 1));
    a.give_all();
    let lent = b.borrow().expect("lent");
    std::thread::scope(|scope| {
        let leaving = scope.spawn(|| a.leave());
        std::thread::sleep(Duration::from_millis(50));
        assert!(!leaving.is_finished(), "a waits for the case on its slot");
        assert!(
            !b.usable(&lent),
            "no new case starts on a leaving member's slot"
        );
        assert!(b.borrow().is_none(), "nor on its other slot");
        drop(lent);
        assert!(leaving.join().expect("leaver"));
    });
    assert!(a.leave(), "a second leave does nothing");
    assert!(b.borrow().is_none());
}

/// The run lends a thread no target holds until it ends, so a target that joins long after the one
/// that left it still takes it.
#[test]
fn the_runs_spare_slots_are_free_for_a_member_that_joins_later() {
    let (dir, run) = (pool(), "run");
    let run = Folder::claim(&dir.path().join(run)).expect("a run folder");
    let spare = SpareSlots::lend(&run, 2).expect("lent");
    let late = Member::join(1, &run, Instant::now() + Duration::from_secs(60));
    let first = late.borrow().expect("a spare slot");
    let second = late.borrow().expect("the other one");
    assert!(late.borrow().is_none(), "the run lent two");
    drop(first);
    assert!(late.borrow().is_some(), "a slot is free once its case ends");
    drop(spare);
    assert!(
        !late.usable(&second) && late.borrow().is_none(),
        "the run ended"
    );
}

#[test]
fn a_member_that_ended_without_leaving_lends_nothing() {
    let dir = pool();
    let (a, b) = (member(dir.path(), 1), member(dir.path(), 1));
    a.give_all();
    // As when its process ends: the member lock goes, and no `left` mark is made.
    *lock(&a.member) = None;
    assert!(b.borrow().is_none());
}

/// A case on the slot of a killed worker runs on, so the run counts that slot as used until it
/// ends.
#[test]
fn a_killed_members_slot_is_orphaned_while_a_borrowers_case_runs_on_it() {
    let dir = pool();
    let run = Folder::claim(&dir.path().join("run")).expect("a run folder");
    assert_eq!(SpareSlots::orphaned(&run), 0, "no pool yet");
    let join = |width| Member::join(width, &run, Instant::now() + Duration::from_secs(60));
    let (a, b) = (join(3), join(1));
    a.give_all();
    let (one, two) = (b.borrow().expect("lent"), b.borrow().expect("lent"));
    assert_eq!(SpareSlots::orphaned(&run), 0, "a is still there");
    *lock(&a.member) = None;
    assert_eq!(SpareSlots::orphaned(&run), 2);
    drop(one);
    assert_eq!(SpareSlots::orphaned(&run), 1);
    drop(two);
    assert_eq!(SpareSlots::orphaned(&run), 0);
}

#[test]
fn a_member_lingers_while_another_wants_a_slot() {
    let dir = pool();
    let (a, b) = (member(dir.path(), 1), member(dir.path(), 1));
    assert_eq!(a.linger(|| false), Duration::ZERO, "nobody waits");
    b.wants(true);
    std::thread::scope(|scope| {
        let lingering = scope.spawn(|| a.linger(|| false));
        std::thread::sleep(Duration::from_millis(80));
        assert!(!lingering.is_finished());
        assert!(b.borrow().is_some(), "a lends while it lingers");
        b.wants(false);
        assert!(lingering.join().expect("linger") >= Duration::from_millis(80));
    });
    b.wants(true);
    assert_eq!(a.linger(|| true), Duration::ZERO, "a stop ends it");
    b.leave();
    assert_eq!(
        a.linger(|| false),
        Duration::ZERO,
        "a member that left waits for nothing"
    );
}

/// A borrower at its thread cap wants no further slot while it still has cases waiting, and goes
/// on with them on the slots it has.
#[test]
fn a_member_lingers_while_a_borrower_that_wants_no_more_runs_on_its_slot() {
    let dir = pool();
    let (a, b) = (member(dir.path(), 2), member(dir.path(), 1));
    b.wants(true);
    a.give_all();
    let lent = b.borrow().expect("lent");
    b.wants(false);
    std::thread::scope(|scope| {
        let lingering = scope.spawn(|| a.linger(|| false));
        std::thread::sleep(Duration::from_millis(80));
        let stayed = !lingering.is_finished();
        let next = b.usable(&lent);
        drop(lent);
        lingering.join().expect("linger");
        assert!(stayed, "a leaves only once b's case is off its slot");
        assert!(next, "b's next case can start on the slot");
    });
    assert_eq!(a.linger(|| false), Duration::ZERO, "nobody uses a's slots");
}

#[test]
fn a_member_alone_counts_its_width_and_shares_nothing() {
    let alone = Member::alone(3, Instant::now());
    assert_eq!(alone.width(), 3);
    assert!(!alone.shares());
    alone.give_all();
    assert!(alone.take_all());
    assert!(alone.borrow().is_none());
    assert_eq!(alone.linger(|| false), Duration::ZERO);
    assert!(alone.leave());
}

#[test]
fn slot_files_name_their_member_and_slot() {
    assert_eq!(slot_name("12-34-0.slot-3"), Some(("12-34-0", 3)));
    assert_eq!(slot_name("12-34-0.member"), None);
    assert_eq!(slot_name("12-34-0.slot-x"), None);
}

/// A finished member stops lending the moment the run has a target that waits for threads, so its
/// width goes back to the run for that target rather than to one that only borrows.
#[test]
fn a_member_stops_lingering_once_the_run_has_a_target_waiting() {
    let dir = pool();
    let mut lending = Lending::at(dir.path().to_owned()).expect("the run lends");
    let a = member_until(dir.path(), 1, Instant::now() + Duration::from_secs(60));
    let b = member(dir.path(), 1);
    b.wants(true);
    std::thread::scope(|scope| {
        let lingering = scope.spawn(|| a.linger(|| false));
        // `a` gives its slot only after its wake is armed, so a lent slot shows both.
        let until = Instant::now() + Duration::from_secs(10);
        while !matches!(*lock(&a.own[0]), Own::Lent(_)) {
            assert!(Instant::now() < until, "a never lent its slot");
            std::thread::yield_now();
        }
        assert!(!lingering.is_finished(), "a lends while no target waits");
        let asked = Instant::now();
        lending.set(true);
        lingering.join().expect("linger");
        assert!(
            asked.elapsed() < Duration::from_secs(30),
            "a left when a target waited, not at its deadline"
        );
    });
}

/// The wake is the coordinator's release of its lock, which a blocked look sees at once: no look on
/// a timer.
#[test]
fn the_run_wakes_a_waiting_look_when_a_target_starts_to_wait() {
    let dir = pool();
    let mut lending = Lending::at(dir.path().to_owned()).expect("the run lends");
    let armed = |dir: &std::path::Path| match waiter(dir, thread) {
        Wake::Armed(woken) => woken,
        _ => panic!("the run's lending file arms a wake"),
    };
    let woken = armed(dir.path());
    assert!(woken.try_recv().is_err(), "no target waits yet");
    lending.set(true);
    let wait = Duration::from_secs(10);
    assert!(
        woken.recv_timeout(wait).is_ok(),
        "the release wakes the look"
    );
    lending.set(false);
    let woken = armed(dir.path());
    assert!(woken.try_recv().is_err(), "the run lends again");
    assert!(
        matches!(waiter(&dir.path().join("none"), thread), Wake::Never),
        "no run, no wake"
    );
}

/// A member whose wake cannot be set up, or whose wake ends without a word, stops lending at once
/// while a borrower still asks, because a target could wait for its width unseen.
#[test]
fn a_member_whose_wake_fails_stops_lending() {
    let dir = pool();
    let _lending = Lending::at(dir.path().to_owned()).expect("the run lends");
    let refused = |_: Look| Err(std::io::Error::other("no thread"));
    let dropped = |look: Look| {
        drop(look);
        Ok(())
    };
    let failures: [&dyn Fn(Look) -> std::io::Result<()>; 2] = [&refused, &dropped];
    for spawn in failures {
        let a = member_until(dir.path(), 1, Instant::now() + Duration::from_secs(90));
        let b = member(dir.path(), 1);
        b.wants(true);
        let asked = Instant::now();
        a.linger_on(|| false, spawn);
        assert!(
            asked.elapsed() < Duration::from_secs(30),
            "a stopped lending, not at its deadline"
        );
        b.wants(false);
    }
}
