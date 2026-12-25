//! A lease whose launcher crashed, whose prober sits in another session, or whose unit's create
//! reply was lost keeps its room while its tree may run, for every kind of unit a launch record
//! can name: a slice and a process group, read through the real record, and each fake profile's
//! unit, read through the same phase and occupancy table.

use super::{LaunchPhase, LaunchRecord, Stage};
use crate::scope::SliceOwnership;
use crate::store::entries::occupies;
use crate::store::{Liveness, Presence};
use fastgate_base::process::{Birth, BootToken, Identity};
use fastgate_exec::capabilities::OwnerDeath;
use fastgate_exec::isolation::fake::{Driver, Fault, Profile};
use fastgate_exec::isolation::handle::Handle;
use fastgate_exec::isolation::spec::UnitSpec;
use fastgate_exec::isolation::stop::StopReason;
use fastgate_exec::isolation::{Backend, Claim, Unit, poll};
use fastgate_exec::process::owned;
use fastgate_exec::producer::{Gate, Home, Producer, Spec};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

pub(in crate::store) const PROFILES: [Profile; 4] = [
    Profile::LinuxSystemd,
    Profile::LinuxGroup,
    Profile::Windows,
    Profile::Macos,
];

/// A launcher that has exited: its ID and start, read while it lived.
pub(in crate::store) fn dead_supervisor() -> Identity {
    let mut child = Command::new("true").spawn().expect("a short process");
    let who = Identity::of(child.id())
        .expect("read")
        .unwrap_or_else(|| Identity {
            pid: child.id(),
            birth: Birth::LinuxTicks {
                ticks: 1,
                boot: BootToken::new(crate::store::boot_id().expect("boot ID")),
            },
        });
    child.wait().expect("it exits");
    who
}

fn free(presence: Presence) -> Liveness {
    occupies(false, || presence)
}

fn this_boot(stage: Stage, edit: impl FnOnce(&mut LaunchRecord)) -> LaunchRecord {
    let mut record = LaunchRecord::admitted();
    record.stage = stage;
    record.boot_id = Some(crate::store::boot_id().expect("boot ID").to_owned());
    record.registered = Some(7);
    edit(&mut record);
    record
}

/// A slice the kernel shows populated, named by a record whose launcher crashed or whose prober
/// has no session of its own: its cgroup answers for it, so it keeps its room. A slice whose
/// creation reply was lost is retiring.
#[test]
fn a_recorded_slice_keeps_its_room_after_each_crash() {
    let root = tempfile::tempdir().expect("a fixture folder");
    let dir = root.path().join("app-qcrash.slice");
    std::fs::create_dir(&dir).expect("a fixture cgroup");
    std::fs::write(dir.join("cgroup.events"), "populated 1\n").expect("populated");
    let dead = dead_supervisor();
    let slice = |r: &mut LaunchRecord| {
        r.ack = Some("crash+abc.ack".into());
        r.slice = Some("app-qcrash.slice".into());
        r.slice_dir = Some(dir.clone());
        r.scope = Some("lcrash.scope".into());
    };
    let crashed = this_boot(Stage::Running, |r| {
        slice(r);
        r.supervisor = Some((dead.pid, ticks(&dead)));
    });
    assert_eq!(
        free(crashed.presence()),
        Liveness::Alive,
        "supervisor-crash"
    );
    let unsupervised = this_boot(Stage::Running, slice);
    assert_eq!(
        free(unsupervised.presence()),
        Liveness::Alive,
        "session-mismatch"
    );
    let lost = this_boot(Stage::Launching, |r| {
        slice(r);
        r.slice_ownership = SliceOwnership::submitting("crash+abc.ack");
    });
    assert_eq!(
        free(lost.presence()),
        Liveness::Retiring,
        "lost-create-reply"
    );

    std::fs::write(dir.join("cgroup.events"), "populated 0\n").expect("emptied");
    assert_eq!(
        free(crashed.presence()),
        Liveness::Dead,
        "an empty slice frees"
    );
}

/// A process group whose launcher crashed keeps its room while the group lives, whoever asks.
#[test]
fn a_recorded_group_keeps_its_room_while_it_lives() {
    let mut leader = Command::new("sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .expect("a group leader");
    let start = crate::machine::procs::start_of(leader.id()).expect("its start");
    let dead = dead_supervisor();
    let crashed = this_boot(Stage::Running, |r| {
        r.ack = Some("crash+abc.ack".into());
        r.supervisor = Some((dead.pid, ticks(&dead)));
        r.group = Some((leader.id(), start));
    });
    assert_eq!(
        free(crashed.presence()),
        Liveness::Alive,
        "supervisor-crash"
    );
    leader.kill().expect("end the group");
    leader.wait().expect("reaped");
    assert_eq!(
        free(crashed.presence()),
        Liveness::Dead,
        "a gone group frees"
    );
}

/// A record still launching that names no unit and no launcher, and has no acknowledgement or
/// has already authorized its command, reads unknown: its command may run, so it keeps its room.
#[test]
fn a_launching_record_with_no_unit_and_no_supervisor_reads_unknown() {
    let no_ack = this_boot(Stage::Launching, |_| {});
    let authorized = this_boot(Stage::Launching, |r| {
        r.ack = Some("crash+def.ack".into());
        r.reservation = Some(crate::store::reservation::Reservation::ExecAuthorized);
    });
    for record in [no_ack, authorized] {
        assert_eq!(LaunchPhase::read(&record), LaunchPhase::Launching);
        let presence = record.presence();
        assert!(
            matches!(&presence, Presence::Unknown(why) if why.contains("names no slice or process group")),
            "{presence:?}"
        );
        assert!(matches!(free(presence), Liveness::Unknown(_)));
    }
}

fn ticks(who: &Identity) -> u64 {
    match who.birth {
        Birth::LinuxTicks { ticks, .. } => ticks,
        _ => 0,
    }
}

pub(in crate::store) fn fake(profile: Profile, faults: &[Fault]) -> Backend {
    Backend::Fake(Driver::new(profile, faults).expect("a fault the profile shows"))
}

fn lease_spec(profile: Profile) -> UnitSpec {
    let spec = UnitSpec::run(
        &format!("queue-crash-{}", std::process::id()),
        Instant::now() + PATIENCE,
    );
    if profile == Profile::LinuxGroup {
        spec.swap_inherited()
    } else {
        spec
    }
}

/// How long what must come may take. The workload of a lease sleeps longer, so its own end is never
/// taken for that of its unit.
pub(in crate::store) const PATIENCE: Duration = Duration::from_secs(60);

/// How long a stop asks before it kills.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// What runs in a fake lease, in the home of one of its targets as a run holds it. Nobody reaps
/// its process, so its ID stays its own.
pub(in crate::store) struct Workload {
    home: Home,
    leader: Producer,
}

impl Workload {
    pub(in crate::store) fn id(&self) -> u32 {
        self.leader.id()
    }

    pub(in crate::store) fn runs(&self) -> bool {
        runs(self.id())
    }
}

/// A fake lease with one released workload in it.
pub(in crate::store) fn running(
    backend: &Backend,
    profile: Profile,
    dir: &std::path::Path,
) -> (Unit, Workload) {
    let lease = backend
        .create(None, &lease_spec(profile), &|_| Ok(()))
        .expect("a lease unit");
    let home = Home::target(Some(&lease), 0, None, STOP_GRACE).expect("a target's home");
    let leader = start_sleep(&home, dir);
    (lease, Workload { home, leader })
}

/// Starts a workload that sleeps longer than any test waits.
fn start_sleep(home: &Home, dir: &std::path::Path) -> Producer {
    // A process has one scratch folder at a time, and each test here brings its own.
    static STARTS: Mutex<()> = Mutex::new(());
    let _one = STARTS.lock().unwrap_or_else(PoisonError::into_inner);
    owned::own_scratch(dir);
    let argv = ["sleep", "150"].map(String::from);
    let spec = Spec {
        argv: &argv,
        env: Vec::new(),
        unexported: &[],
        removed: &[],
        isolated: false,
        low: false,
        cwd: dir,
        marker: dir.join("marker"),
    };
    let mut placed = |_| Ok(());
    let mut gate = Gate {
        deadline: Some(Instant::now() + PATIENCE),
        check: None,
        placed: &mut placed,
    };
    home.start(&spec, &mut gate).expect("the workload starts")
}

/// Whether `pid` still runs: it exists and is no zombie waiting to be reaped.
pub(in crate::store) fn runs(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .and_then(|(_, rest)| rest.trim_start().chars().next())
            .is_some_and(|state| !matches!(state, 'Z' | 'X'))
    })
}

pub(in crate::store) fn finish(lease: &Unit, work: Workload) {
    let _ = lease.retire(StopReason::Cancel, STOP_GRACE);
    let _ = work.home.kill();
}

/// Each fake profile's unit, its launcher dead: a backend whose kernel ends a dead owner's tree
/// frees the room only once the tree is gone; every other keeps it while the tree runs, until the
/// sweeper ends the tree.
#[test]
fn a_fake_unit_keeps_its_room_after_its_supervisor_crashes() {
    for profile in PROFILES {
        let backend = fake(profile, &[Fault::SupervisorCrash]);
        let dir = tempfile::tempdir().expect("scratch");
        let (lease, work) = running(&backend, profile, dir.path());
        let phase = LaunchPhase::Started {
            supervisor: Some(dead_supervisor()),
            unit: Some(lease.handle().clone()),
        };
        let ask = |unit: &Handle, who: Option<&Identity>| backend.presence(unit, who);
        let occupancy = || free(phase.unit_presence(&ask).expect("a unit"));
        if profile.declared().owner_death == OwnerDeath::KernelKill {
            let pid = work.id();
            let ended = poll::wait(PATIENCE, || {
                // Read the room before the process: a freed room seen while it still runs is a
                // fault, and a process that stops running never runs again.
                if occupancy() == Liveness::Dead {
                    assert!(!runs(pid), "{profile:?} freed a live tree");
                }
                !runs(pid)
            });
            assert!(ended, "{profile:?}: the dead owner's tree is ended");
            assert!(
                poll::wait(PATIENCE, || occupancy() == Liveness::Dead),
                "{profile:?}: the room comes back once the tree is gone"
            );
        } else {
            std::thread::sleep(Duration::from_millis(300));
            assert!(work.runs(), "the tree runs on");
            assert_eq!(occupancy(), Liveness::Alive, "{profile:?}");
        }
        finish(&lease, work);
    }
}

/// A prober in another session: where the backend cannot open the unit, a live launcher keeps it
/// present and a dead one leaves it retiring; elsewhere the OS answers for any prober.
#[test]
fn a_fake_unit_keeps_its_room_for_a_prober_in_another_session() {
    for profile in PROFILES {
        let faults: &[Fault] = if profile == Profile::Windows {
            &[Fault::SessionMismatch]
        } else {
            &[]
        };
        let backend = fake(profile, faults);
        let dir = tempfile::tempdir().expect("scratch");
        let (lease, work) = running(&backend, profile, dir.path());
        let ask = |unit: &Handle, who: Option<&Identity>| backend.presence(unit, who);
        let with = |supervisor| LaunchPhase::Started {
            supervisor,
            unit: Some(lease.handle().clone()),
        };
        let me = Identity::this().expect("this process");
        let alive = with(Some(me)).unit_presence(&ask).expect("a unit");
        let dead = with(Some(dead_supervisor()))
            .unit_presence(&ask)
            .expect("a unit");
        assert_eq!(free(alive), Liveness::Alive, "{profile:?}");
        let expected = if profile == Profile::Windows {
            Liveness::Retiring
        } else {
            Liveness::Alive
        };
        assert_eq!(free(dead), expected, "{profile:?}");
        finish(&lease, work);
    }
}

/// A unit whose maker heard no reply may exist: its recorded name keeps the room.
#[test]
fn a_fake_unit_with_a_lost_create_reply_keeps_its_room() {
    for profile in PROFILES {
        let backend = fake(profile, &[Fault::LostCreateReply]);
        let named = std::cell::RefCell::new(None);
        let made = backend.create(None, &lease_spec(profile), &|claim| {
            if let Claim::Handle(handle) = claim {
                named.replace(Some((*handle).clone()));
            }
            Ok(())
        });
        assert!(made.is_err_and(|fault| fault.leaves_unit()), "{profile:?}");
        let unit = named.take().expect("recorded before it was made");
        let phase = LaunchPhase::UnitRecorded(unit.clone());
        let ask = |unit: &Handle, who: Option<&Identity>| backend.presence(unit, who);
        assert_eq!(
            free(phase.unit_presence(&ask).expect("a unit")),
            Liveness::Retiring,
            "{profile:?}"
        );
        if let Handle::Fake { id } = unit {
            fastgate_exec::isolation::fake::state::remove(id);
        }
    }
}
