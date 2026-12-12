//! I4, I5 and I6: room and width come back only once a unit is shown empty.

use super::harness::{self, ROLE_ENV, SUBJECTS, Subject, alive, ends, folder, made, pid_in};
use crate::capabilities::OwnerDeath;
use crate::isolation::handle::{Census, Handle, Presence, Swept};
use crate::isolation::phase::{UnitEvent, UnitPhase};
use crate::isolation::stop::StopStep;
use crate::isolation::{group, signal};
use fastgate_base::process::Identity;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A workload that leaves a grandchild behind and exits at once.
const LEAVES_ONE: &str = "sleep 30 & echo $! > \"$1\"; exit 0";

#[test]
fn i4_a_unit_keeps_its_room_until_a_census_shows_it_empty() {
    harness::each(
        module_path!(),
        "i4_a_unit_keeps_its_room_until_a_census_shows_it_empty",
        &SUBJECTS,
        charged_until_empty,
    );
}

fn charged_until_empty(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    let left = dir.path().join("left");
    let mut running = made.run(dir.path(), LEAVES_ONE, &[&left]);
    assert!(running.child.wait().expect("the leader exits").success());
    let pid = pid_in(&left);
    assert!(alive(pid));
    assert!(
        matches!(made.target.census(), Census::Populated { .. }),
        "an exited leader does not empty its unit"
    );
    let presence = made.backend.presence(made.lease.handle(), None);
    assert_eq!(presence, Presence::Present, "the lease keeps its room");
    made.retire_target();
    assert!(ends(pid), "retirement ends the grandchild");
    assert!(matches!(made.target.census(), Census::Empty(_)));
    // A group is the one this process runs in, which still runs.
    if !matches!(subject, Subject::Group | Subject::GroupFollower) {
        assert_eq!(
            made.backend.presence(made.lease.handle(), None),
            Presence::Absent
        );
    }
}

#[test]
fn i5_a_dead_supervisor_frees_no_room_while_its_tree_may_run() {
    harness::each(
        module_path!(),
        "i5_a_dead_supervisor_frees_no_room_while_its_tree_may_run",
        &SUBJECTS,
        supervisor_dies,
    );
}

#[test]
fn i5_a_dead_supervisor_frees_no_room_while_a_leaf_that_left_its_group_runs() {
    harness::each(
        module_path!(),
        "i5_a_dead_supervisor_frees_no_room_while_a_leaf_that_left_its_group_runs",
        &SUBJECTS,
        leaf_outlives_its_parent,
    );
}

/// Where the supervisor child writes its unit's name and its grandchild's process ID.
const SHARED_ENV: &str = "FG_TEST_CONTRACT_SHARED";

/// Which workload the supervisor child starts: unset for a grandchild beside a running parent,
/// or [`LEFT`] for one that left the unit's process group and whose parent then exited.
const WORKLOAD_ENV: &str = "FG_TEST_CONTRACT_WORKLOAD";
const LEFT: &str = "left";

/// A grandchild in a session, and so a process group, of its own, whose parent waits for the
/// file `$2` and then exits, so nothing in the unit's group is its ancestor any more.
const LEAVES_ITS_GROUP: &str =
    "setsid sleep 30 & echo $! > \"$1\"; while [ ! -e \"$2\" ]; do sleep 0.02; done; exit 0";

/// A lease whose supervisor was killed with SIGKILL while its tree ran.
pub(super) struct Orphaned {
    pub(super) handle: Handle,
    pub(super) supervisor: Identity,
    pub(super) grandchild: u32,
    /// The ledger the supervisor kept of its tree's members.
    pub(super) ledger: PathBuf,
    /// Keeps the folder the supervisor shared its names in.
    _shared: tempfile::TempDir,
}

impl Orphaned {
    /// Clears what the killed supervisor left: the run slice it made in the user manager, or the
    /// folders of the fake lease and target it never dropped, numbered next after each other.
    pub(super) fn clear(&self) {
        match &self.handle {
            Handle::Slice { unit, .. } => stop_orphaned_slice(unit),
            Handle::Fake { id } => {
                crate::isolation::fake::state::remove(*id);
                crate::isolation::fake::state::remove(id + 1);
            }
            Handle::Group { .. } => {}
        }
    }
}

/// Runs this binary's test `test` against `subject` as a supervisor child, which makes a lease and
/// a target and starts a workload with a grandchild, then kills the child with SIGKILL. The test
/// must call [`supervise`] when [`ROLE_ENV`] is set.
pub(super) fn orphaned(subject: Subject, test: &str) -> Orphaned {
    orphaned_running(subject, test, None)
}

/// As [`orphaned`], with the supervisor child starting the workload `workload` names.
fn orphaned_running(subject: Subject, test: &str, workload: Option<&str>) -> Orphaned {
    let shared = folder();
    let path = shared.path().to_path_buf();
    let test = test.to_owned();
    let workload = workload.map(PathBuf::from);
    let runner = std::thread::spawn(move || {
        let mut env = vec![(ROLE_ENV, Path::new("supervisor")), (SHARED_ENV, &path)];
        if let Some(workload) = &workload {
            env.push((WORKLOAD_ENV, workload));
        }
        harness::run_child(&test, subject, &env)
    });
    let grandchild = pid_in(&shared.path().join("grandchild"));
    let supervisor = pid_in(&shared.path().join("supervisor"));
    let handle = read_handle(&shared.path().join("handle"), supervisor, subject);
    let identity = Identity::of(supervisor)
        .expect("read")
        .expect("the supervisor lives");
    let killed = rustix::process::Pid::from_raw(supervisor as i32).expect("a process ID");
    rustix::process::kill_process(killed, rustix::process::Signal::KILL).expect("kill it");
    let ended = runner.join().expect("the supervisor's runner");
    assert!(
        ended
            .as_ref()
            .is_err_and(|why| why.starts_with("signal: 9")),
        "it was killed: {ended:?}"
    );
    Orphaned {
        handle,
        supervisor: identity,
        grandchild,
        ledger: crate::isolation::group::ledger::file_in(&shared.path().join("ledger")),
        _shared: shared,
    }
}

/// Whether `subject`'s sweep refuses any lease, and the reason it gives: the real systemd
/// backend's run slice has no verified creation record, a follower's group is led by a process
/// other than its supervisor, and where the kernel ends a dead owner's tree there is nothing to
/// sweep.
pub(super) fn sweep_refusal(subject: Subject) -> Option<&'static str> {
    match subject {
        Subject::Systemd => Some("no verified creation record"),
        Subject::GroupFollower => Some("led by another process"),
        Subject::Fake(profile) => match profile.declared().owner_death {
            OwnerDeath::Sweep => None,
            OwnerDeath::KernelKill => Some("the kernel ends a dead owner's tree"),
            OwnerDeath::RunsOn => Some("cannot end a dead owner's tree"),
        },
        Subject::Group => None,
    }
}

fn supervisor_dies(subject: Subject) {
    if std::env::var_os(ROLE_ENV).is_some() {
        return supervise(subject);
    }
    let test = harness::test_name(
        module_path!(),
        "i5_a_dead_supervisor_frees_no_room_while_its_tree_may_run",
    );
    freed_only_once_gone(subject, &orphaned(subject, &test));
}

/// As I5, with a grandchild that left the unit's process group and whose parent then exited, so
/// nothing in the group is its ancestor: a group unit still finds it through its supervisor's
/// ledger, and every other unit through what holds its tree.
fn leaf_outlives_its_parent(subject: Subject) {
    if std::env::var_os(ROLE_ENV).is_some() {
        return supervise(subject);
    }
    let test = harness::test_name(
        module_path!(),
        "i5_a_dead_supervisor_frees_no_room_while_a_leaf_that_left_its_group_runs",
    );
    freed_only_once_gone(subject, &orphaned_running(subject, &test, Some(LEFT)));
}

/// The rest of I5 for `orphan`: a sweep ends its tree or refuses, and no answer frees its room
/// while the grandchild runs.
fn freed_only_once_gone(subject: Subject, orphan: &Orphaned) {
    let (handle, grandchild) = (&orphan.handle, orphan.grandchild);
    let backend = subject.backend(&[]);
    let declared = backend.declared();
    if declared.owner_death == OwnerDeath::KernelKill {
        assert!(
            crate::isolation::poll::wait(Duration::from_secs(10), || !alive(grandchild)),
            "the kernel ends the tree of a dead owner"
        );
    } else {
        std::thread::sleep(Duration::from_millis(300));
        assert!(alive(grandchild), "the tree runs on until it is swept");
    }
    // Every subject is asked: one that cannot sweep must refuse and send nothing.
    let swept = backend.sweep(handle, &orphan.supervisor, Some(&orphan.ledger));
    let ended_by_sweep = match (&swept, sweep_refusal(subject)) {
        (Err(why), Some(reason)) => {
            assert!(why.contains(reason), "{subject:?}: {why}");
            false
        }
        (result, Some(_)) => panic!("{subject:?} swept a lease it cannot prove: {result:?}"),
        (result, None) => {
            assert_eq!(result, &Ok(Swept::Sent), "{subject:?}");
            assert!(ends(grandchild), "the sweep ends the tree");
            true
        }
    };
    // Every answer until the tree is gone keeps the room, and the one after it frees it.
    let mut answers = Vec::new();
    let freed = crate::isolation::poll::wait(Duration::from_secs(10), || {
        let presence = backend.presence_in(handle, Some(&orphan.supervisor), Some(&orphan.ledger));
        let live = alive(grandchild);
        answers.push((presence.clone(), live));
        if live && declared.owner_death != OwnerDeath::KernelKill && !ended_by_sweep {
            end_tree(handle);
        }
        presence == Presence::Absent
    });
    for (presence, live) in &answers {
        assert!(
            !(*presence == Presence::Absent && *live),
            "freed while it ran: {answers:?}"
        );
    }
    assert!(freed, "the room was never freed: {answers:?}");
    orphan.clear();
}

/// The supervisor child: makes a lease and a target, starts a workload with a grandchild, names
/// both, then waits to be killed.
pub(super) fn supervise(subject: Subject) {
    let shared = PathBuf::from(std::env::var_os(SHARED_ENV).expect("the shared folder"));
    let made = made(subject, &[]);
    let left = std::env::var_os(WORKLOAD_ENV).is_some_and(|w| w == LEFT);
    let (script, go) = if left {
        (LEAVES_ITS_GROUP, shared.join("go"))
    } else {
        (
            "sleep 30 & echo $! > \"$1\"; exec sleep 30",
            shared.join("unused"),
        )
    };
    let mut running = made.run(&shared, script, &[&shared.join("grandchild.tmp"), &go]);
    let _ = pid_in(&shared.join("grandchild.tmp"));
    let ledger = shared.join("ledger");
    std::fs::create_dir(&ledger).expect("the ledger's folder");
    // A group unit's launcher is this process, which leads the group, so it names itself.
    let me = std::process::id();
    let born = fastgate_base::process::linux::start_ticks(me).expect("this process's start");
    crate::isolation::group::ledger::Ledger::new(&ledger, (me, born))
        .begin(running.child.id())
        .expect("the ledger");
    if left {
        std::fs::write(&go, "").expect("let the parent exit");
        assert!(running.child.wait().expect("the parent exits").success());
    }
    std::fs::write(shared.join("handle"), write_handle(made.lease.handle())).expect("name it");
    std::fs::rename(shared.join("grandchild.tmp"), shared.join("grandchild")).expect("publish");
    std::fs::write(shared.join("supervisor"), std::process::id().to_string()).expect("me");
    std::thread::sleep(Duration::from_secs(60));
    panic!("the supervisor was not killed");
}

fn write_handle(handle: &Handle) -> String {
    match handle {
        Handle::Slice { unit, dir, .. } => format!("slice\n{unit}\n{}", dir.display()),
        Handle::Group { leader } => format!("group\n{}", leader.pid),
        Handle::Fake { id } => format!("fake\n{id}"),
    }
}

/// The handle the supervisor wrote. A group's leader, named while it lives, is the supervisor
/// when it leads its group, and the process that leads the group when it does not.
fn read_handle(path: &Path, supervisor: u32, subject: Subject) -> Handle {
    let text = std::fs::read_to_string(path).expect("the handle");
    let lines: Vec<&str> = text.lines().collect();
    match lines[..] {
        ["slice", unit, dir] => Handle::Slice {
            unit: unit.into(),
            dir: dir.into(),
            ownership: Default::default(),
        },
        ["group", pid] => {
            let pid = pid.parse::<u32>().expect("a process ID");
            assert_eq!(pid == supervisor, subject == Subject::Group, "{subject:?}");
            Handle::Group {
                leader: Identity::of(pid).expect("read").expect("the leader lives"),
            }
        }
        ["fake", id] => Handle::Fake {
            id: id.parse().expect("a fake unit number"),
        },
        _ => panic!("a malformed handle: {text}"),
    }
}

/// Kills what is left of a dead supervisor's tree, which this process now reaps.
pub(super) fn end_tree(handle: &Handle) {
    let _ = try_end_tree(handle);
}

/// As [`end_tree`], or why the tree could not be read or signalled. Under load the bounded reads
/// behind it can time out, and then nothing is sent.
pub(super) fn try_end_tree(handle: &Handle) -> Result<(), String> {
    match handle {
        Handle::Slice { dir, .. } => signal::Tree::Slice(dir).signal(rustix::process::Signal::KILL),
        Handle::Group { .. } | Handle::Fake { .. } => group::members::signal_descendants(
            group::members::descendants()?,
            rustix::process::Signal::KILL,
        ),
    }
}

/// Stops the run slice a killed supervisor left empty in the user manager.
fn stop_orphaned_slice(unit: &str) {
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "stop", unit])
        .status();
}

#[test]
fn i6_a_unit_is_retired_by_its_census_never_by_its_leaders_exit() {
    harness::each(
        module_path!(),
        "i6_a_unit_is_retired_by_its_census_never_by_its_leaders_exit",
        &SUBJECTS,
        census_retires,
    );
}

fn census_retires(subject: Subject) {
    let made = made(subject, &[]);
    let bar = made.target.kind().retirement();
    let dir = folder();
    let left = dir.path().join("left");
    let mut phase = UnitPhase::Creating
        .advance(UnitEvent::Created(made.target.applied().clone()))
        .expect("armed");
    let mut running = made.run(dir.path(), LEAVES_ONE, &[&left]);
    phase = phase.advance(UnitEvent::Released).expect("populated");
    running.child.wait().expect("the leader exits");
    let pid = pid_in(&left);
    phase = phase.advance(UnitEvent::LeaderExited).expect("draining");
    let census = made.target.census();
    phase = phase
        .advance(UnitEvent::Census { census, bar })
        .expect("a census");
    assert_eq!(
        phase,
        UnitPhase::Draining,
        "the leader's exit returned nothing"
    );
    made.target.stop(StopStep::Hard).expect("killed");
    let retired = crate::isolation::poll::wait(Duration::from_secs(5), || {
        let census = made.target.census();
        phase = phase
            .clone()
            .advance(UnitEvent::Census { census, bar })
            .expect("a census");
        matches!(phase, UnitPhase::Retired(_))
    });
    assert!(retired, "the census shows the unit empty: {phase:?}");
    assert!(ends(pid), "retirement ends the leftover process");
}

#[test]
fn i6_side_by_side_targets_retire_apart_where_the_backend_allows_it() {
    harness::each(
        module_path!(),
        "i6_side_by_side_targets_retire_apart_where_the_backend_allows_it",
        &SUBJECTS,
        retire_apart,
    );
}

fn retire_apart(subject: Subject) {
    let made = made(subject, &[]);
    let parallel = made.lease.parallel();
    assert_eq!(
        parallel,
        made.backend.declared().parallel,
        "the unit and its backend agree"
    );
    if !parallel {
        // A group cannot tell one target's tree from another's, so its targets run one by one.
        assert_eq!(made.lease.kind(), crate::capabilities::Kind::Group);
        return;
    }
    let other = made
        .backend
        .create(Some(&made.lease), &harness::target_spec(1), &|_| Ok(()))
        .expect("a second target");
    let dir = folder();
    let mut first = made.run(dir.path(), "exec sleep 30", &[]);
    let started = dir.path().join("other");
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", "echo $$ > \"$1\"; exec sleep 30", "contract"])
        .arg(&started);
    let mut second = made
        .backend
        .spawn(&other, &command, &dir.path().join("marker-other"))
        .expect("held")
        .release()
        .expect("released");
    let pid = pid_in(&started);
    made.retire_target();
    first.child.wait().expect("reap the first target");
    assert!(alive(pid), "retiring one target leaves its sibling running");
    assert!(matches!(other.census(), Census::Populated { .. }));
    assert!(matches!(
        other.retire(crate::isolation::stop::StopReason::Cancel, harness::GRACE),
        crate::isolation::handle::Retirement::Proved(_)
    ));
    second.child.wait().expect("reap the second target");
}
