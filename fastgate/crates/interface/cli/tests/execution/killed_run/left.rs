//! Nothing of a run is left when only one of its two supervisors is killed: the launcher, which
//! holds the lease's unit, or the coordinator, which started the targets and records them.

use super::*;

/// The target ignores SIGTERM and has a child in a session of its own, which no process group
/// reaches. `quick` is the next run, which clears what a killed one recorded.
const CONFIG: &str = r#"
[target.sleeper]
runner = "command"
command = ["sh", "-c", "trap '' TERM; setsid sleep 600 & printf '%s\\n' \"$!\" > detached.pid; printf '%s\\n' \"$$\" > child.pid.tmp && mv child.pid.tmp child.pid && exec sleep 600"]
budget = "30s"
timeout = "600s"

[target.quick]
runner = "command"
command = ["true"]
budget = "30s"
"#;

/// A run that sleeps, with every process that a kill must reach.
struct Asleep {
    sample: Sample,
    guard: Cleanup,
    starter: Child,
    tree: [Identity; 2],
    lease: PathBuf,
}

impl Asleep {
    /// `None` where the machine has no user systemd, so the lease has no slice.
    fn start() -> Option<Self> {
        let sample = Sample::new();
        sample.write("fastgate.toml", &crate::common::bounded(CONFIG));
        commit(sample.dir.path(), "a sleeper with a detached child");
        let queue_root = sample.runtime().join("fastgate/queue");
        let mut guard = Cleanup::new(queue_root.clone());
        let mut starter = sample
            .command()
            .args(["run", "sleeper", "--json"])
            .stdin(Stdio::null())
            .stdout(answer_file(&sample))
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn fastgate run");
        let sleeper = wait_for_pid(&sample, &mut starter);
        guard.sleeper_pid = Some(sleeper.pid);
        let detached = fs::read_to_string(sample.dir.path().join("detached.pid"))
            .expect("the detached child's pid")
            .trim()
            .parse()
            .expect("a pid");
        let detached = Identity::of(detached)
            .expect("read the detached child's identity")
            .expect("the detached child is live");
        let store = Store::at(&queue_root).expect("private queue store");
        let scan = store.scan().expect("scan private queue");
        let record = store
            .launch_record(scan.leases[0].lease.run())
            .expect("read launch record")
            .expect("active launch record");
        let Some(lease) = record.slice_dir else {
            guard.child = Some(starter);
            return None;
        };
        Some(Self {
            sample,
            guard,
            starter,
            tree: [sleeper, detached],
            lease,
        })
    }

    /// The process the launcher started: the coordinator of the run.
    fn coordinator(&self) -> Pid {
        let launch = self.sample.runtime().join("fastgate/queue/v5/launch");
        let pid = fs::read_dir(launch)
            .expect("read launch dir")
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "ack"))
            .filter_map(|e| fs::read_to_string(e.path()).ok())
            .find_map(|text| {
                let started = text.lines().find_map(|l| l.strip_prefix("started "))?;
                started.split(' ').next()?.parse().ok()
            })
            .expect("the launcher wrote its command's pid");
        Pid::from_raw(pid).expect("a pid")
    }

    /// The launcher: the parent of the coordinator.
    fn launcher(&self) -> Pid {
        rustix::process::Pid::from_raw(parent_of(self.coordinator())).expect("the launcher's pid")
    }

    /// Ends the wait for the run, then checks that its whole tree, the lease's unit and, after
    /// one more run, its private records are gone.
    fn nothing_is_left(mut self) {
        for (who, label) in self.tree.iter().zip(["sleeper", "detached child"]) {
            assert_exits_within(who, ARRIVES, label);
        }
        self.guard.sleeper_pid = None;
        let answer = self.starter.wait().expect("the starter ends");
        assert_ne!(answer.code(), Some(0), "a killed run never passes");
        let gone = Instant::now() + ARRIVES;
        while self.lease.exists() && Instant::now() < gone {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!self.lease.exists(), "left: {}", self.lease.display());
        let next = self.sample.run(&["run", "quick", "--json"]);
        assert_eq!(next.status.code(), Some(0), "{next:?}");
        let records: Vec<_> = fs::read_dir(self.sample.scratch())
            .expect("read the scratch root")
            .filter_map(Result::ok)
            .filter(|e| e.path().is_dir())
            .map(|e| e.path())
            .collect();
        assert!(records.is_empty(), "left: {records:?}");
    }
}

fn parent_of(pid: Pid) -> i32 {
    fs::read_to_string(format!("/proc/{}/status", pid.as_raw_nonzero()))
        .expect("read the coordinator's status")
        .lines()
        .find_map(|l| l.strip_prefix("PPid:")?.trim().parse().ok())
        .expect("its parent")
}

#[test]
fn a_killed_coordinator_leaves_nothing_of_its_run() {
    let Some(run) = Asleep::start() else { return };
    kill_process(run.coordinator(), Signal::KILL).expect("SIGKILL the coordinator");
    run.nothing_is_left();
}

#[test]
fn a_killed_launcher_leaves_nothing_of_its_run() {
    let Some(run) = Asleep::start() else { return };
    kill_process(run.launcher(), Signal::KILL).expect("SIGKILL the launcher");
    run.nothing_is_left();
}

#[test]
fn a_launcher_and_coordinator_killed_at_once_leave_nothing_of_their_run() {
    let Some(run) = Asleep::start() else { return };
    let (launcher, coordinator) = (run.launcher(), run.coordinator());
    // Neither can act on the other's end.
    kill_process(launcher, Signal::STOP).expect("SIGSTOP the launcher");
    kill_process(coordinator, Signal::KILL).expect("SIGKILL the coordinator");
    kill_process(launcher, Signal::KILL).expect("SIGKILL the launcher");
    run.nothing_is_left();
}
