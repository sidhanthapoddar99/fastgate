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

/// The queue's slice holds the launcher's scope and the target's slice, and nothing between: the
/// run makes no slice of its own. systemd stops the target when the launcher is gone.
#[test]
fn a_queued_runs_target_is_directly_in_the_leases_slice_and_bound_to_the_launcher() {
    let Some(run) = Asleep::start() else { return };
    let units: Vec<String> = fs::read_dir(&run.lease)
        .expect("read the lease's slice")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().into_string().expect("a unit name"))
        .collect();
    let kind = |unit: &str| {
        let own = unit.rsplit('-').next().expect("a unit name");
        own.chars().next().expect("a kind")
    };
    let named = |wanted: char| units.iter().find(|unit| kind(unit) == wanted);
    let (Some(launcher), Some(target), 2) = (named('l'), named('t'), units.len()) else {
        panic!("the lease holds {units:?}");
    };
    let bound = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "--property=BindsTo",
            "--value",
            "--",
            target,
        ])
        .output()
        .expect("ask the user manager");
    assert_eq!(String::from_utf8_lossy(&bound.stdout).trim(), launcher);
    kill_process(run.launcher(), Signal::KILL).expect("SIGKILL the launcher");
    run.nothing_is_left();
}

/// Two runs started by one queued command share its lease, each with a target 0. Neither takes the
/// other's slice, and the end of one leaves the other's target alone.
#[test]
fn two_runs_in_one_lease_keep_their_targets_apart() {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(
            r#"
[target.waits]
runner = "command"
command = ["sh", "-c", "touch waits-started; while [ ! -e quick-ended ]; do sleep 0.05; done"]
budget = "60s"

[target.quick]
runner = "command"
command = ["sh", "-c", "while [ ! -e waits-started ]; do sleep 0.05; done"]
budget = "60s"
"#,
        ),
    );
    commit(sample.dir.path(), "two runs in one lease");
    let fastgate = env!("CARGO_BIN_EXE_fastgate");
    let both = format!(
        "'{fastgate}' run waits & '{fastgate}' run quick; quick=$?; touch quick-ended; \
         wait $! && exit $quick"
    );
    let out = sample.run(&["queue", "exec", "--threads", "2", "--", "sh", "-c", &both]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
}

/// Two runs in one queued shell, one of them with a detached child. The shell keeps the lease alive
/// when a run is killed, so only that run's own records can end what it left.
#[test]
fn a_run_killed_in_a_shared_lease_is_cleaned_up_while_the_lease_lives() {
    if crate::common::guard_off() {
        return;
    }
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(
            r#"
[target.killed]
runner = "command"
command = ["sh", "-c", "setsid sleep 600 </dev/null >/dev/null 2>&1 & echo $! > detached.tmp; echo $$ > leader.pid; mv detached.tmp detached.pid; while [ ! -e release-killed ]; do sleep 0.05; done"]
budget = "60s"

[target.other]
runner = "command"
command = ["sh", "-c", "touch other-started; while [ ! -e release-other ]; do sleep 0.05; done"]
budget = "60s"

[target.quick]
runner = "command"
command = ["true"]
budget = "30s"
"#,
        ),
    );
    commit(sample.dir.path(), "a run killed in a shared lease");
    let at = |name: &str| sample.dir.path().join(name);
    let fastgate = env!("CARGO_BIN_EXE_fastgate");
    let both = format!(
        "'{fastgate}' run killed & echo $! > coordinator.tmp; mv coordinator.tmp coordinator.pid; \
         '{fastgate}' run other"
    );
    let mut guard = Cleanup::new(sample.runtime().join("fastgate/queue"));
    let mut shell = sample
        .command()
        .args(["queue", "exec", "--threads", "2", "--", "sh", "-c", &both])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the shared lease");
    let started = Instant::now() + ARRIVES;
    while !(at("detached.pid").exists() && at("other-started").exists()) {
        assert!(Instant::now() < started, "both targets start");
        assert!(shell.try_wait().expect("poll the shell").is_none());
        std::thread::sleep(Duration::from_millis(20));
    }
    let who = |file: &str| {
        let pid = fs::read_to_string(at(file)).expect("read a pid");
        Identity::of(pid.trim().parse().expect("a pid"))
            .expect("read an identity")
            .expect("a live process")
    };
    let (coordinator, leader) = (who("coordinator.pid"), who("leader.pid"));
    let detached = who("detached.pid");
    guard.sleeper_pid = Some(detached.pid);

    let pid = Pid::from_raw(coordinator.pid as i32).expect("a pid");
    kill_process(pid, Signal::KILL).expect("SIGKILL one coordinator");
    // The command ends too, so nothing but the unit still names the detached child.
    fs::write(at("release-killed"), "").expect("let the command end");
    assert_exits_within(&leader, ARRIVES, "the killed run's command");

    let next = sample.run(&["run", "quick", "--json"]);
    assert_eq!(next.status.code(), Some(0), "{next:?}");
    assert_exits_within(&detached, ARRIVES, "the killed run's detached child");
    guard.sleeper_pid = None;
    assert!(
        shell.try_wait().expect("poll the shell").is_none(),
        "the other run and the shell go on"
    );
    fs::write(at("release-other"), "").expect("let the other run end");
    let ended = shell.wait().expect("the shell ends");
    assert_eq!(ended.code(), Some(0), "the other run passes");
}
