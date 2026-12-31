use super::*;
use crate::store::launch::crash_tests::{
    PATIENCE, PROFILES, dead_supervisor, fake, finish, running, runs,
};
use fastgate_base::process::Birth;
use fastgate_exec::capabilities::{OwnerDeath, Proof};
use fastgate_exec::isolation::fake::Fault;
use fastgate_exec::isolation::poll;
use fastgate_exec::isolation::sweep::proved_dead;
use std::cell::Cell;
use std::time::Duration;

fn states() -> [Orphan; 5] {
    [
        Orphan::Supervised,
        Orphan::Claimed,
        Orphan::Sent,
        Orphan::Cleared,
        Orphan::Unknown("unread".into()),
    ]
}

fn events() -> [Seen; 5] {
    [
        Seen::Watched,
        Seen::Abandoned,
        Seen::Sent,
        Seen::Empty,
        Seen::Unreadable("unread".into()),
    ]
}

#[test]
fn every_move_of_the_orphan_machine_is_the_table() {
    use Orphan as O;
    let unknown = || O::Unknown("unread".into());
    // Rows are states, columns are Watched, Abandoned, Sent, Empty, Unreadable.
    let table: [(Orphan, [Option<Orphan>; 5]); 5] = [
        (
            O::Supervised,
            [
                Some(O::Supervised),
                Some(O::Claimed),
                None,
                Some(O::Supervised),
                Some(O::Supervised),
            ],
        ),
        (
            O::Claimed,
            [
                Some(O::Supervised),
                Some(O::Claimed),
                Some(O::Sent),
                Some(O::Cleared),
                Some(unknown()),
            ],
        ),
        (
            O::Sent,
            [
                Some(O::Supervised),
                Some(O::Claimed),
                Some(O::Sent),
                Some(O::Cleared),
                Some(unknown()),
            ],
        ),
        (O::Cleared, [None, None, None, None, None]),
        (
            unknown(),
            [
                Some(O::Supervised),
                Some(O::Claimed),
                Some(O::Sent),
                Some(O::Cleared),
                Some(unknown()),
            ],
        ),
    ];
    assert_eq!(
        table.clone().map(|(from, _)| from),
        states(),
        "every state has a row"
    );
    for (from, row) in table {
        for (seen, expected) in events().into_iter().zip(row) {
            let moved = from.advance(seen.clone());
            match expected {
                Some(to) => assert_eq!(moved, Ok(to), "{from:?} on {seen:?}"),
                None => assert_eq!(
                    moved,
                    Err(Refused {
                        from: from.name(),
                        seen: seen.name(),
                    }),
                    "{from:?} on {seen:?}"
                ),
            }
        }
    }
}

#[test]
fn only_a_claim_that_asks_for_or_follows_a_stop_is_kept_on_disk() {
    for state in states() {
        assert_eq!(
            state.kept(),
            matches!(state, Orphan::Claimed | Orphan::Sent | Orphan::Unknown(_)),
            "{state:?}"
        );
    }
}

#[test]
fn a_claim_reads_back_as_written() {
    for state in [
        Orphan::Claimed,
        Orphan::Sent,
        Orphan::Unknown("unread".into()),
    ] {
        let claim = Claim {
            registered: Some(7),
            supervisor: Some((41, 900)),
            state,
        };
        let bytes = serde_json::to_vec(&claim).expect("write");
        assert_eq!(
            serde_json::from_slice::<Claim>(&bytes).expect("read"),
            claim
        );
    }
    let written = serde_json::to_value(Claim {
        registered: Some(7),
        supervisor: Some((41, 900)),
        state: Orphan::Claimed,
    })
    .expect("write");
    assert_eq!(
        written,
        serde_json::json!({"registered": 7, "supervisor": [41, 900], "state": "claimed"})
    );
}

/// A started phase naming `unit` and `supervisor`.
fn started(unit: Handle, supervisor: Identity) -> LaunchPhase {
    LaunchPhase::Started {
        supervisor: Some(supervisor),
        unit: Some(unit),
    }
}

/// A unit whose sweepability and liveness the look below is asked about.
fn group() -> Handle {
    Handle::Group {
        leader: dead_supervisor(),
    }
}

#[test]
fn a_lease_is_abandoned_only_when_its_lock_is_free_and_its_launcher_is_proved_dead() {
    let me = Identity::this().expect("this process");
    let phase = started(group(), me.clone());
    let unreadable = || Seen::Unreadable("unread".into());
    let ok = |_: &Handle, _: &Identity| Ok(());
    let look_with = |lock: Liveness, presence: Presence, dead: Result<bool, String>| {
        let asked = Cell::new(false);
        let seen = look(
            lock,
            Ok(&phase),
            || presence,
            ok,
            |_| {
                asked.set(true);
                dead
            },
        );
        (seen, asked.get())
    };
    // The lock is read first: a held lock is never looked past.
    assert_eq!(
        look_with(Liveness::Alive, Presence::Present, Ok(true)),
        (Seen::Watched, false)
    );
    assert_eq!(
        look_with(Liveness::Gone, Presence::Present, Ok(true)),
        (Seen::Empty, false)
    );
    assert_eq!(
        look_with(
            Liveness::Unknown("unread".into()),
            Presence::Present,
            Ok(true)
        ),
        (unreadable(), false)
    );
    // Then the unit: a unit that holds nothing more is no orphan.
    for presence in [Presence::Absent, Presence::Retiring] {
        assert_eq!(
            look_with(Liveness::Dead, presence, Ok(true)),
            (Seen::Empty, false)
        );
    }
    assert_eq!(
        look_with(Liveness::Dead, Presence::Unknown("unread".into()), Ok(true)),
        (unreadable(), false)
    );
    // Then the launcher, whose death must be proved.
    assert_eq!(
        look_with(Liveness::Dead, Presence::Present, Ok(true)),
        (Seen::Abandoned, true)
    );
    assert_eq!(
        look_with(Liveness::Dead, Presence::Present, Ok(false)),
        (Seen::Watched, true)
    );
    assert_eq!(
        look_with(Liveness::Dead, Presence::Present, Err("unread".into())),
        (unreadable(), true)
    );
}

#[test]
fn a_lease_the_sweeper_cannot_prove_is_the_runs_is_never_claimed() {
    let dead = dead_supervisor();
    let never =
        |_: &Identity| -> Result<bool, String> { panic!("its launcher is not asked about") };
    let present = || Presence::Present;
    let refuse = |_: &Handle, _: &Identity| Err("not provable".into());
    let ok = |_: &Handle, _: &Identity| Ok(());
    let phases = [
        LaunchPhase::Started {
            supervisor: None,
            unit: Some(group()),
        },
        LaunchPhase::Started {
            supervisor: Some(dead.clone()),
            unit: None,
        },
        LaunchPhase::UnitRecorded(group()),
        LaunchPhase::Launching,
        LaunchPhase::Ended {
            unit: Some(group()),
        },
        LaunchPhase::Unknown {
            unit: Some(group()),
        },
    ];
    for phase in &phases {
        assert_eq!(
            look(Liveness::Dead, Ok(phase), present, ok, never),
            Seen::Watched,
            "{phase:?}"
        );
    }
    let phase = started(group(), dead);
    assert_eq!(
        look(Liveness::Dead, Ok(&phase), present, refuse, never),
        Seen::Watched
    );
    assert_eq!(
        look(Liveness::Dead, Err("no record".into()), present, ok, never),
        Seen::Unreadable("no record".into())
    );
}

#[test]
fn a_sweep_reports_what_it_did() {
    assert_eq!(swept(Ok(Swept::Sent)), Seen::Sent);
    assert_eq!(swept(Ok(Swept::Gone(Proof::Kernel))), Seen::Empty);
    assert_eq!(
        swept(Err("refused".into())),
        Seen::Unreadable("refused".into())
    );
}

/// Each fake profile's unit, its launcher killed while its tree runs: where the backend sweeps,
/// the first scan claims it, the sweep ends the tree, and the room comes back only once the tree
/// is gone; where the kernel ends it, the scan never claims it.
#[test]
fn a_fake_units_orphaned_tree_is_swept_before_its_room_comes_back() {
    for profile in PROFILES {
        let backend = fake(profile, &[Fault::SupervisorCrash]);
        let dir = tempfile::tempdir().expect("scratch");
        let (lease, work) = running(&backend, profile, dir.path());
        let pid = work.id();
        let phase = started(lease.handle().clone(), dead_supervisor());
        let look_now = || {
            look(
                Liveness::Dead,
                Ok(&phase),
                || match &phase {
                    LaunchPhase::Started {
                        supervisor,
                        unit: Some(unit),
                    } => backend.presence(unit, supervisor.as_ref()),
                    _ => unreachable!(),
                },
                |unit, supervisor| backend.sweepable(unit, supervisor),
                proved_dead,
            )
        };
        let declared = profile.declared().owner_death;
        let mut state = Orphan::Supervised;
        if declared == OwnerDeath::KernelKill {
            assert!(
                poll::wait(PATIENCE, || {
                    let seen = look_now();
                    assert_ne!(seen, Seen::Abandoned, "{profile:?} claimed a kernel's tree");
                    if seen == Seen::Empty {
                        assert!(!runs(pid), "{profile:?} freed a live tree");
                    }
                    seen == Seen::Empty
                }),
                "{profile:?}: the kernel ended the tree"
            );
            finish(&lease, work);
            continue;
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(runs(pid), "{profile:?}: the tree runs on until it is swept");
        state = state.advance(look_now()).expect("a move");
        assert_eq!(state, Orphan::Claimed, "{profile:?}");
        let LaunchPhase::Started {
            supervisor: Some(supervisor),
            unit: Some(unit),
        } = &phase
        else {
            unreachable!()
        };
        state = state
            .advance(swept(backend.sweep(unit, supervisor, None)))
            .expect("a move");
        assert_eq!(state, Orphan::Sent, "{profile:?}");
        let cleared = poll::wait(PATIENCE, || {
            let seen = look_now();
            if seen == Seen::Empty {
                assert!(!runs(pid), "{profile:?} freed a live tree");
            }
            seen == Seen::Empty
        });
        assert!(
            cleared,
            "{profile:?}: the room comes back once the tree is gone"
        );
        assert_eq!(state.advance(Seen::Empty), Ok(Orphan::Cleared));
        finish(&lease, work);
    }
}

/// Each fake profile's unit whose launcher lives, or whose lease's lock is held: the scan never
/// claims it, and nothing is sent to its tree.
#[test]
fn a_fake_unit_with_a_live_launcher_or_a_held_lock_is_never_claimed() {
    for profile in PROFILES {
        let backend = fake(profile, &[]);
        let dir = tempfile::tempdir().expect("scratch");
        let (lease, work) = running(&backend, profile, dir.path());
        let me = Identity::this().expect("this process");
        for (lock, supervisor) in [
            (Liveness::Dead, me.clone()),
            (Liveness::Alive, dead_supervisor()),
        ] {
            let phase = started(lease.handle().clone(), supervisor.clone());
            let seen = look(
                lock.clone(),
                Ok(&phase),
                || backend.presence(lease.handle(), Some(&supervisor)),
                |unit, supervisor| backend.sweepable(unit, supervisor),
                proved_dead,
            );
            assert_eq!(seen, Seen::Watched, "{profile:?} {lock:?}");
            assert_eq!(Orphan::Supervised.advance(seen), Ok(Orphan::Supervised));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(work.runs(), "{profile:?}: untouched");
        finish(&lease, work);
    }
}

/// A store holding one lease for run `orphan`, its lock free, whose record names a process group
/// led by a launcher that has exited, with the claim `state` on disk. Gives the store, the run and
/// the record.
fn claimed_lease(dir: &Path, state: Orphan) -> (Store, RunId, LaunchRecord) {
    let store = Store::at(&dir.join("queue")).expect("store");
    let run = RunId::new("orphan").expect("id");
    std::fs::write(store.lease_path(&run), b"{}").expect("a lease no one holds");
    let dead = dead_supervisor();
    let Birth::LinuxTicks { ticks, .. } = dead.birth else {
        panic!("a Linux birth")
    };
    let mut record = LaunchRecord::admitted();
    record.stage = crate::store::Stage::Running;
    record.boot_id = Some(crate::store::boot_id().expect("boot ID").to_owned());
    record.registered = Some(7);
    record.supervisor = Some((dead.pid, ticks));
    record.group = Some((dead.pid, ticks));
    record.ack = Some("orphan+fixture.ack".into());
    std::fs::write(
        store.launch_path(&run),
        serde_json::to_vec(&record).expect("JSON"),
    )
    .expect("its launch record");
    let claim = Claim {
        registered: record.registered,
        supervisor: record.supervisor,
        state,
    };
    store.keep_claim(&run, &claim).expect("the claim");
    (store, run, record)
}

/// A run with a service whose launcher leads a group with one command, `pid`.
struct Killable {
    _dir: tempfile::TempDir,
    store: Store,
    run: RunId,
    launcher: std::process::Child,
    pid: u32,
    record: LaunchRecord,
}

fn ticks(pid: u32) -> u64 {
    let who = Identity::of(pid).expect("read").expect("it lives");
    let Birth::LinuxTicks { ticks, .. } = who.birth else {
        panic!("a Linux birth")
    };
    ticks
}

impl Killable {
    fn new() -> Self {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().expect("scratch");
        let said = dir.path().join("pid");
        let script = "sleep 60 & echo $! > \"$1.new\"; mv \"$1.new\" \"$1\"; exec sleep 60";
        let mut launcher = std::process::Command::new("sh");
        launcher.args(["-c", script, "sh"]).arg(&said);
        let launcher = launcher.process_group(0).spawn().expect("a launcher");
        let started = ticks(launcher.id());
        assert!(poll::wait(PATIENCE, || said.exists()));
        let pid = std::fs::read_to_string(&said).expect("its ID");

        let store = Store::at(&dir.path().join("queue")).expect("store");
        let guard = store.admission().expect("the lock");
        let mut ticket = fastgate_schedule::model::Ticket::fixture("killed", 1, 1 << 30);
        ticket.seq = store.next_seq(&guard).expect("a number");
        let lease = fastgate_schedule::model::Lease::fixture(ticket, 1);
        drop(store.write_lease(&guard, &lease).expect("a lease"));
        drop(guard);
        let mut record = LaunchRecord::admitted();
        record.stage = crate::store::Stage::Running;
        record.boot_id = Some(crate::store::boot_id().expect("boot ID").to_owned());
        record.registered = Some(lease.ticket.seq);
        record.supervisor = Some((launcher.id(), started));
        record.group = Some((launcher.id(), started));
        record.ack = Some("killed+fixture.ack".into());
        record.external_services.insert("home/mail".into());
        let path = store.launch_path(lease.run());
        std::fs::write(path, serde_json::to_vec(&record).expect("JSON")).expect("its record");
        Self {
            run: lease.run().clone(),
            pid: pid.trim().parse().expect("a number"),
            _dir: dir,
            store,
            launcher,
            record,
        }
    }

    fn kill_launcher(&mut self) {
        self.launcher.kill().expect("killed");
        self.launcher.wait().expect("reaped");
    }

    /// Writes what the launcher noted of its processes.
    fn note(&self, text: &str) {
        let ledger = self.store.ledger_of(&self.record).expect("its ledger");
        std::fs::create_dir_all(ledger.parent().expect("a folder")).expect("its folder");
        std::fs::write(ledger, text).expect("its ledger");
    }

    /// Reaps the command once it ends, because another test can have made this process the one that
    /// inherits orphans.
    fn reaps(&self) -> std::thread::JoinHandle<()> {
        let pid = rustix::process::Pid::from_raw(self.pid.cast_signed()).expect("its ID");
        std::thread::spawn(move || {
            let _ = rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::empty());
        })
    }

    fn free(&self) -> usize {
        let free = self.store.abandoned_services_matching("home/");
        free.expect("a look").len()
    }
}

/// The launcher was killed, and a command that it started runs on in its group.
#[test]
fn what_a_killed_run_with_a_service_left_running_is_ended_and_only_then_its_service_is_free() {
    let mut killed = Killable::new();
    let pid = killed.pid;
    let soon = Duration::from_millis(100);
    let left = |prefix, within| killed_left(&killed.store, prefix, within);
    assert_eq!(
        left("home/", soon),
        [killed.run.clone()],
        "its launcher lives"
    );
    assert!(runs(pid) && killed.free() == 0);
    killed.kill_launcher();
    let left = |prefix, within| killed_left(&killed.store, prefix, within);
    assert_eq!(left("other/", soon), []);
    assert!(runs(pid) && killed.free() == 0, "not a run of that home");
    let unproved = left("home/", soon);
    assert_eq!(
        unproved,
        [killed.run.clone()],
        "nothing ties the process to it"
    );
    assert!(runs(pid) && killed.free() == 0);
    let (launcher, started) = killed.record.supervisor.expect("a launcher");
    let named = serde_json::json!({
        "boot_id": killed.record.boot_id,
        "launcher": { "pid": launcher, "ticks": started },
        "members": [{ "pid": pid, "ticks": ticks(pid) }],
    });
    killed.note(&named.to_string());
    let reaps = killed.reaps();
    assert_eq!(left("home/", PATIENCE), []);
    reaps.join().expect("reaped");
    assert!(!runs(pid) && killed.free() == 1);
}

fn killed_left(store: &Store, prefix: &str, within: Duration) -> Vec<RunId> {
    let left = store.end_leftovers(prefix, within).expect("a look");
    assert!(left.iter().all(|run| run.still.is_ok()), "{left:?}");
    left.into_iter().map(|run| run.run).collect()
}

/// Its note of its processes is damaged, so one that left the group can still run.
#[test]
fn a_killed_run_whose_end_cannot_be_told_is_returned() {
    let mut killed = Killable::new();
    killed.kill_launcher();
    let reaps = killed.reaps();
    let command = rustix::process::Pid::from_raw(killed.pid.cast_signed()).expect("its ID");
    rustix::process::kill_process(command, rustix::process::Signal::KILL).expect("killed");
    reaps.join().expect("reaped");
    killed.note("torn");
    let soon = Duration::from_millis(100);
    let left = killed.store.end_leftovers("home/", soon).expect("a look");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].run, killed.run);
    let why = left[0].still.as_ref().expect_err("it cannot be told");
    assert!(why.contains("members.json"), "{why}");
    assert_eq!(killed.store.leftovers("home/").expect("a look"), left);
    assert_eq!(killed.store.leftovers("other/").expect("a look"), []);
    assert_eq!(killed.free(), 0);
}

/// The sweep step runs outside the admission lock, so it checks the lease again before it acts:
/// only a `claimed` claim is swept, and only while the lease's lock is free and its record still
/// names the run the claim was made for. Its result never overwrites a claim a later look moved.
#[test]
fn a_sweep_acts_only_on_a_claimed_lease_whose_lock_is_free_and_whose_record_is_the_claims() {
    let calls = Cell::new(0);
    let sent = |_: &Handle, _: &Identity, _: Option<&Path>| {
        calls.set(calls.get() + 1);
        Ok(Swept::Sent)
    };

    // A claimed lease, still free and still the same run, is swept once and moves to `sent`.
    let dir = tempfile::tempdir().expect("scratch");
    let (store, run, record) = claimed_lease(dir.path(), Orphan::Claimed);
    let seen = Cell::new(None);
    store.sweep_orphans_with(&|unit, supervisor, ledger| {
        seen.set(Some((
            unit.clone(),
            supervisor.clone(),
            ledger.map(Path::to_path_buf),
        )));
        sent(unit, supervisor, ledger)
    });
    assert_eq!(calls.get(), 1, "a claimed lease is swept");
    let LaunchPhase::Started {
        supervisor: Some(supervisor),
        unit: Some(unit),
    } = LaunchPhase::read(&record)
    else {
        panic!("a started record")
    };
    let ledger = store.ledger_of(&record);
    assert_eq!(
        seen.take(),
        Some((unit, supervisor, ledger)),
        "the record's unit and its launcher's ledger"
    );
    assert_eq!(store.read_claim(&run).map(|c| c.state), Some(Orphan::Sent));
    // A claim that asks for no stop is never swept.
    store.sweep_orphans_with(&sent);
    assert_eq!(calls.get(), 1, "a sent claim is not swept again");
    assert_eq!(store.read_claim(&run).map(|c| c.state), Some(Orphan::Sent));

    // A lease whose lock was taken again after the claim is not swept, and its claim goes.
    let dir = tempfile::tempdir().expect("scratch");
    let (store, run, _) = claimed_lease(dir.path(), Orphan::Claimed);
    let held = std::fs::File::open(store.lease_path(&run)).expect("the lease");
    held.lock().expect("its lock");
    store.sweep_orphans_with(&sent);
    assert_eq!(calls.get(), 1, "a locked lease is never swept");
    assert_eq!(store.read_claim(&run), None, "its claim is dropped");
    drop(held);

    // A record that names another launch than the claim's is not swept, and the claim goes.
    let dir = tempfile::tempdir().expect("scratch");
    let (store, run, mut record) = claimed_lease(dir.path(), Orphan::Claimed);
    record.registered = Some(8);
    std::fs::write(
        store.launch_path(&run),
        serde_json::to_vec(&record).expect("JSON"),
    )
    .expect("a later record");
    store.sweep_orphans_with(&sent);
    assert_eq!(calls.get(), 1, "another launch's lease is never swept");
    assert_eq!(store.read_claim(&run), None, "its claim is dropped");

    // A claim a later look moved while the sweep ran keeps that look's state.
    let dir = tempfile::tempdir().expect("scratch");
    let (store, run, record) = claimed_lease(dir.path(), Orphan::Claimed);
    let later = Claim {
        registered: record.registered,
        supervisor: record.supervisor,
        state: Orphan::Unknown("read again".into()),
    };
    store.sweep_orphans_with(&|unit, supervisor, ledger| {
        store.keep_claim(&run, &later).expect("a later look");
        sent(unit, supervisor, ledger)
    });
    assert_eq!(calls.get(), 2);
    assert_eq!(store.read_claim(&run), Some(later), "the later look stands");

    // A sweep that fails leaves the claim unknown, to be looked at again.
    let dir = tempfile::tempdir().expect("scratch");
    let (store, run, _) = claimed_lease(dir.path(), Orphan::Claimed);
    store.sweep_orphans_with(&|_, _, _| Err("refused".into()));
    assert_eq!(
        store.read_claim(&run).map(|c| c.state),
        Some(Orphan::Unknown("refused".into()))
    );
}

/// A sweep that begins after its caller's deadline sweeps nothing and leaves each claim as it
/// was, for a later attempt; one with time left sweeps.
#[test]
fn a_sweep_past_its_callers_deadline_leaves_the_claim_for_later() {
    let calls = Cell::new(0);
    let sent = |_: &Handle, _: &Identity, _: Option<&Path>| {
        calls.set(calls.get() + 1);
        Ok(Swept::Sent)
    };
    let dir = tempfile::tempdir().expect("scratch");
    let (store, run, _) = claimed_lease(dir.path(), Orphan::Claimed);
    let past = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(2));
    fastgate_base::bounded_io::within(Some(past), || store.sweep_orphans_with(&sent));
    assert_eq!(calls.get(), 0, "nothing is swept past the deadline");
    assert_eq!(
        store.read_claim(&run).map(|c| c.state),
        Some(Orphan::Claimed)
    );
    let later = std::time::Instant::now() + std::time::Duration::from_secs(30);
    fastgate_base::bounded_io::within(Some(later), || store.sweep_orphans_with(&sent));
    assert_eq!(calls.get(), 1);
    assert_eq!(store.read_claim(&run).map(|c| c.state), Some(Orphan::Sent));
}
