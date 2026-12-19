//! The darwin group over real processes, read through `/proc`.

use super::*;
use crate::capabilities::Proof;
use crate::isolation::handle::Census;
use std::time::Duration;

fn sh(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", script]);
    command
}

fn wait_for(path: &std::path::Path) {
    let end = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < end, "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The supervisor holds its exited leader unreaped, so the group's number stays its own. The held
/// zombie leader counts as ended, and the group is shown empty once its child ends too.
#[test]
fn a_held_zombie_leader_counts_as_ended_and_its_group_retires() {
    let root = tempfile::tempdir().expect("fixture");
    let go = root.path().join("go");
    let script = format!(
        "(while [ ! -e '{}' ]; do sleep 0.02; done) & sleep 0.2; exit 0",
        go.display()
    );
    let mut group = Group::spawn(&mut sh(&script), None).expect("started");
    let end = Instant::now() + Duration::from_secs(10);
    while group.try_wait().expect("polled").is_none() {
        assert!(Instant::now() < end, "the leader never exited");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(group.census(), Census::Populated { .. }));
    std::fs::write(&go, "").expect("released");
    group
        .retire(Instant::now() + Duration::from_secs(10))
        .expect("waited")
        .expect("retired");
    assert_eq!(group.census(), Census::Empty(Proof::Observed));
    assert!(group.try_wait().expect("kept").is_some_and(|s| s.success()));
}

/// Answers `Exited` for the first read, as a leader that ran and ended before its group was
/// followed shows, then reads `/proc`.
#[derive(Default)]
struct EndedAtFirstRead(std::sync::atomic::AtomicBool);

impl ProcSource for EndedAtFirstRead {
    fn read(&self, pid: u32) -> Read {
        if self.0.swap(true, std::sync::atomic::Ordering::SeqCst) {
            Native.read(pid)
        } else {
            Read::Exited
        }
    }

    fn children(&self, parent: u32) -> Result<Vec<u32>, String> {
        Native.children(parent)
    }

    fn group(&self, group: u32) -> Result<Vec<u32>, String> {
        Native.group(group)
    }

    fn all(&self) -> Result<Vec<u32>, String> {
        Native.all()
    }

    fn footprint(&self, pid: u32) -> Result<u64, String> {
        Native.footprint(pid)
    }
}

/// A command that ended before its group's first read started a group that ended, not a start
/// that failed: its leader is this process's unreaped child, so its ID is still its own. The group
/// keeps following what the leader left in it, and the leader's exit is collected as any other.
#[test]
fn a_leader_that_ended_before_its_first_read_is_a_started_group_that_ended() {
    let root = tempfile::tempdir().expect("fixture");
    let go = root.path().join("go");
    let script = format!(
        "(while [ ! -e '{}' ]; do sleep 0.02; done) & exit 3",
        go.display()
    );
    let source = Box::new(EndedAtFirstRead::default());
    let mut group = Group::spawn_reading(&mut sh(&script), None, source).expect("started");
    let pid = group.id();
    assert_eq!(group.leader().pid, pid);
    let end = Instant::now() + Duration::from_secs(10);
    while group.try_wait().expect("polled").is_none() {
        assert!(Instant::now() < end, "the leader never exited");
        std::thread::sleep(Duration::from_millis(10));
    }
    let held = fastgate_base::process::Identity::of(pid).expect("read");
    assert_eq!(
        held.as_ref(),
        Some(group.leader()),
        "the leader's own identity"
    );
    assert!(matches!(group.census(), Census::Populated { .. }));
    std::fs::write(&go, "").expect("released");
    group
        .retire(Instant::now() + Duration::from_secs(10))
        .expect("waited")
        .expect("retired");
    assert_eq!(group.census(), Census::Empty(Proof::Observed));
    assert_eq!(
        group.try_wait().expect("kept").and_then(|s| s.code()),
        Some(3)
    );
}

/// A grandchild that starts a session of its own before its parent exits is followed, counted
/// as escaped, and killed by the hard stop with the rest of the group.
#[test]
fn a_setsid_escapee_is_tracked_frozen_and_killed() {
    let root = tempfile::tempdir().expect("fixture");
    let pid_file = root.path().join("escapee");
    let script = format!(
        "setsid sh -c 'echo $$ > \"{0}.tmp\"; mv \"{0}.tmp\" \"{0}\"; exec sleep 30' & sleep 30",
        pid_file.display()
    );
    let mut group = Group::spawn(&mut sh(&script), None).expect("started");
    wait_for(&pid_file);
    let escapee: u32 = std::fs::read_to_string(&pid_file)
        .expect("its ID")
        .trim()
        .parse()
        .expect("a number");
    let _ = group.try_wait();
    group.watch.tick(Instant::now() + super::super::SCAN_EVERY);
    assert!(group.watch().tracker().tracks(escapee), "followed");
    assert!(group.watch().escaped() >= 1, "counted as escaped");
    group.stop(StopStep::Hard).expect("stopped");
    group
        .retire(Instant::now() + Duration::from_secs(10))
        .expect("waited")
        .expect("retired");
    assert!(read(escapee).is_none(), "the escapee was killed");
}

/// The policer kills a group whose footprint passes its budget on the first sample over it, and
/// keeps the kill for the report.
#[test]
fn a_group_over_its_budget_is_killed_on_the_first_sample_over_it() {
    let mut group = Group::spawn(&mut sh("sleep 30"), Some(1)).expect("started");
    let end = Instant::now() + Duration::from_secs(10);
    while group.try_wait().expect("polled").is_none() {
        assert!(Instant::now() < end, "the policer never killed");
        std::thread::sleep(Duration::from_millis(10));
    }
    let kill = group.watch().policed().expect("policed");
    assert!(kill.sampled > kill.budget);
    group
        .retire(Instant::now() + Duration::from_secs(10))
        .expect("waited")
        .expect("retired");
}

#[test]
fn a_group_holds_its_members_and_no_other_process() {
    let mut group = Group::spawn(&mut sh("sleep 30"), None).expect("started");
    let leader = group.leader().clone();
    assert!(group.holds(&leader));
    let me = Identity::this().expect("this process");
    assert!(!group.holds(&me));
    group.stop(StopStep::Hard).expect("stopped");
    group
        .retire(Instant::now() + Duration::from_secs(10))
        .expect("waited")
        .expect("retired");
}

#[test]
fn retire_honors_an_expired_deadline_even_when_every_census_adds_a_new_member() {
    use super::super::source::table::{Shared, live};
    use super::super::watch::{Event, ForkEvents};
    use std::sync::atomic::{AtomicU32, Ordering};

    struct NoopEvents;
    impl ForkEvents for NoopEvents {
        fn watch(&mut self, _pid: u32) -> Result<(), String> {
            Ok(())
        }
        fn drain(&mut self) -> Result<Vec<Event>, String> {
            Ok(Vec::new())
        }
        fn wait(&mut self, _wait: Duration) -> Result<Vec<Event>, String> {
            Ok(Vec::new())
        }
    }

    let table = Shared::default();
    let leader = live(100, 10, 1, 100, 50);
    table.0.put(leader.clone(), 10);
    let tracker = Tracker::new(50, false, 1);
    let mut watch = Watch::new(
        Box::new(table.clone()),
        Box::new(table.clone()),
        Some(Box::new(NoopEvents)),
        tracker,
    );
    watch.add_group(&leader).expect("added");

    let counts = AtomicU32::new(0);
    let next_pid = AtomicU32::new(101);
    let expired = Instant::now();
    let result = retire_watch(&mut watch, expired, |watch| {
        counts.fetch_add(1, Ordering::SeqCst);
        let pid = next_pid.fetch_add(1, Ordering::SeqCst);
        table.0.put(live(pid, u64::from(pid), 100, 100, 50), 10);
        watch.census(Leader {
            pid: 100,
            exited_unreaped: false,
        })
    });
    assert!(result.is_err(), "expired deadline must fail retirement");
    assert_eq!(
        counts.load(Ordering::SeqCst),
        1,
        "expired deadline must stop on the first count instead of looping on new watches"
    );
}
