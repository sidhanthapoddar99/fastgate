//! Runs one contract test once per backend, each in a fresh process of this test binary, and the
//! units and workloads the tests share.

use crate::isolation::fake::{Driver, Fault, Profile};
use crate::isolation::handle::{Membership, Retirement};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::stop::StopReason;
use crate::isolation::{Backend, Held, Running, Unit, group, systemd};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// Names the backend a child process of this test binary runs a test against.
pub(super) const SUBJECT_ENV: &str = "FG_TEST_CONTRACT_SUBJECT";
/// Names what a child does inside a test that needs a second process.
pub(super) const ROLE_ENV: &str = "FG_TEST_CONTRACT_ROLE";
/// How long one backend's run of one test may take.
const CHILD_DEADLINE: Duration = Duration::from_secs(120);
/// The grace a contract test's stop allows before it turns hard.
pub(super) const GRACE: Duration = Duration::from_millis(500);

/// The fakes alone, for a test of what each imitated platform holds.
pub(super) const FAKES: [Subject; 4] = [
    Subject::Fake(Profile::LinuxSystemd),
    Subject::Fake(Profile::LinuxGroup),
    Subject::Fake(Profile::Windows),
    Subject::Fake(Profile::Macos),
];

/// A backend a contract test runs against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Subject {
    Systemd,
    Group,
    /// The group backend in a process that does not lead the group it runs in, as a command
    /// started in a shell's job or a launcher's group does.
    GroupFollower,
    Fake(Profile),
}

pub(super) const SUBJECTS: [Subject; 7] = [
    Subject::Systemd,
    Subject::Group,
    Subject::GroupFollower,
    Subject::Fake(Profile::LinuxSystemd),
    Subject::Fake(Profile::LinuxGroup),
    Subject::Fake(Profile::Windows),
    Subject::Fake(Profile::Macos),
];

impl Subject {
    pub(super) fn name(self) -> String {
        match self {
            Self::Systemd => "systemd".into(),
            Self::Group => "group".into(),
            Self::GroupFollower => "group-follower".into(),
            Self::Fake(profile) => format!("fake:{}", profile.name()),
        }
    }

    fn parse(name: &str) -> Self {
        SUBJECTS
            .into_iter()
            .find(|subject| subject.name() == name)
            .unwrap_or_else(|| panic!("`{name}` is no contract subject"))
    }

    /// The backend, with `faults` when it is a fake.
    pub(super) fn backend(self, faults: &[Fault]) -> Backend {
        match self {
            Self::Systemd => Backend::Systemd(systemd::Driver),
            Self::Group | Self::GroupFollower => Backend::Group(group::Driver),
            Self::Fake(profile) => {
                Backend::Fake(Driver::new(profile, faults).expect("a fault the profile shows"))
            }
        }
    }

    /// A lease's spec this backend can make: swap off where a lease holds it, else inherited.
    pub(super) fn lease_spec(self) -> UnitSpec {
        let spec = UnitSpec::run(&registration(), Instant::now() + Duration::from_secs(60));
        match self {
            Self::Group | Self::GroupFollower | Self::Fake(Profile::LinuxGroup) => {
                spec.swap_inherited()
            }
            Self::Systemd | Self::Fake(_) => spec,
        }
    }
}

/// A run's registration that no other test process shares.
pub(super) fn registration() -> String {
    format!("contract-{}", std::process::id())
}

/// The spec of the `index`th target inside a lease, which asks nothing of its own.
pub(super) fn target_spec(index: usize) -> UnitSpec {
    let deadline = Instant::now() + Duration::from_secs(60);
    UnitSpec::nested(registration(), Level::Target(index), deadline)
}

/// A lease's unit and its first target's unit, made by one backend.
pub(super) struct Made {
    pub(super) backend: Backend,
    pub(super) target: Unit,
    pub(super) lease: Unit,
}

pub(super) fn made(subject: Subject, faults: &[Fault]) -> Made {
    let backend = subject.backend(faults);
    let lease = backend
        .create(None, &subject.lease_spec(), &|_| Ok(()))
        .expect("the lease's unit");
    let target = backend
        .create(Some(&lease), &target_spec(0), &|_| Ok(()))
        .expect("the target's unit");
    Made {
        backend,
        target,
        lease,
    }
}

/// Stops `unit` for `reason` until it is shown empty at its backend's bar. A machine under load can
/// take longer than the grace to end a killed process. The answer is then not known yet, so the
/// unit is asked again.
pub(super) fn shown_empty(unit: &Unit, reason: StopReason) {
    for _ in 0..20 {
        match unit.retire(reason, GRACE) {
            Retirement::Proved(proof) => return assert!(proof.meets(unit.kind().retirement())),
            Retirement::Unknown(why) => assert!(why.contains("before its deadline"), "{why}"),
        }
    }
    panic!("the unit was never shown empty");
}

impl Made {
    /// Starts `script` with `files` as its arguments in the target's unit, held.
    pub(super) fn spawn(&self, dir: &Path, script: &str, files: &[&Path]) -> Held {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script, "contract"]).args(files);
        self.backend
            .spawn(&self.target, &command, &dir.join("marker"))
            .expect("a held workload")
    }

    /// Starts and releases `script`.
    pub(super) fn run(&self, dir: &Path, script: &str, files: &[&Path]) -> Running {
        self.spawn(dir, script, files)
            .release()
            .expect("a released workload")
    }

    /// Ends every process of the target's unit and checks it was shown empty.
    pub(super) fn retire_target(&self) {
        shown_empty(&self.target, StopReason::Cancel);
    }

    pub(super) fn membership(&self, unit: &Unit, pid: u32) -> Membership {
        let who = fastgate_base::process::Identity::of(pid)
            .expect("read the process")
            .expect("the process lives");
        self.backend.membership(unit.handle(), &who)
    }
}

/// Waits for `done`, which must come. How soon says something about the machine and nothing about a
/// unit, so the limit only ends a test that is red. A workload sleeps longer than that, or its own end
/// would look like that of its unit.
pub(super) fn comes(done: impl FnMut() -> bool) -> bool {
    crate::isolation::poll::wait(Duration::from_secs(60), done)
}

/// Waits for the process ID written to `path`.
pub(super) fn pid_in(path: &Path) -> u32 {
    let mut pid = None;
    assert!(
        comes(|| {
            pid = std::fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse().ok());
            pid.is_some()
        }),
        "no process ID in {}",
        path.display()
    );
    pid.expect("a process ID")
}

/// Whether process `pid` is alive and not a zombie.
pub(super) fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        fastgate_base::proc::Stat::parse(&stat)
            .is_some_and(|f| !matches!(f.state(), Some("Z" | "X")))
    })
}

/// Whether process `pid` ends. A killed process leaves its cgroup's process list as it starts to
/// exit, a moment before it reads as a zombie, so an empty census can come first.
pub(super) fn ends(pid: u32) -> bool {
    comes(|| !alive(pid))
}

/// A private folder for one test's files.
pub(super) fn folder() -> tempfile::TempDir {
    tempfile::tempdir().expect("a test folder")
}

/// The full test name of `name` in `module`, as this test binary takes it with `--exact`.
pub(super) fn test_name(module: &str, name: &str) -> String {
    format!("{module}::{name}")
        .trim_start_matches("fastgate_exec::")
        .to_owned()
}

/// Runs `body` against every subject in `subjects` at once, each in a fresh process of this binary. In
/// that process the body runs alone, with this process as the reaper of its children's trees.
pub(super) fn each(module: &str, name: &str, subjects: &[Subject], body: fn(Subject)) {
    if let Some(chosen) = std::env::var_os(SUBJECT_ENV) {
        let subject = Subject::parse(&chosen.to_string_lossy());
        prepare(subject);
        body(subject);
        return;
    }
    let test = test_name(module, name);
    let run = |subject: Subject| {
        if let Some(why) = unavailable(subject) {
            eprintln!("{test}: skipped for {}: {why}", subject.name());
            return None;
        }
        let ran = run_child(&test, subject, &[]);
        ran.err().map(|why| format!("{}: {why}", subject.name()))
    };
    let failed: Vec<String> = std::thread::scope(|scope| {
        let runs: Vec<_> = subjects
            .iter()
            .map(|&subject| scope.spawn(move || run(subject)))
            .collect();
        let ended = runs
            .into_iter()
            .map(|run| run.join().expect("a subject's run"));
        ended.flatten().collect()
    });
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// Runs this binary's test `test` against `subject` in a child, with `env` added, and says why
/// it failed.
pub(super) fn run_child(test: &str, subject: Subject, env: &[(&str, &Path)]) -> Result<(), String> {
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", test, "--nocapture", "--test-threads", "1"])
        .env(SUBJECT_ENV, subject.name())
        .env_remove(crate::isolation::fake::SELECT_ENV);
    for (name, value) in env {
        command.env(name, value);
    }
    // A follower joins a group a sleeping process leads, so it does not lead its own.
    let leader = match subject {
        Subject::GroupFollower => {
            let mut sleeper = Command::new("/bin/sleep");
            sleeper.arg("600");
            std::os::unix::process::CommandExt::process_group(&mut sleeper, 0);
            let sleeper = fastgate_base::reaper::spawn(&mut sleeper)
                .map_err(|e| format!("the group's leader could not start: {e}"))?;
            let pgid = i32::try_from(sleeper.id()).expect("a process ID");
            std::os::unix::process::CommandExt::process_group(&mut command, pgid);
            Some(sleeper)
        }
        _ => {
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            None
        }
    };
    let output = group::tree::with_parallel_children(|| output_within(command));
    if let Some(mut leader) = leader {
        let _ = leader.kill();
        let _ = leader.wait();
    }
    let output = output
        .map_err(|why| format!("the child could not run: {why}"))?
        .map_err(|why| format!("the child could not run: {why}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && stdout.contains("1 passed") {
        return Ok(());
    }
    Err(format!(
        "{}\n{stdout}{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    ))
}

/// The child's output, or its kill once it ran past the deadline. The child is registered as this
/// process's own, so a reaper running here never takes its exit status, and its output goes to
/// unnamed files, which nothing can leave behind.
fn output_within(mut command: Command) -> std::io::Result<std::process::Output> {
    use std::io::{Read, Seek};
    let mut out = tempfile::tempfile()?;
    let mut err = tempfile::tempfile()?;
    command.stdout(out.try_clone()?).stderr(err.try_clone()?);
    let mut child = fastgate_base::reaper::spawn(&mut command)?;
    let deadline = Instant::now() + CHILD_DEADLINE;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let read = |file: &mut std::fs::File| -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        file.rewind()?;
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(std::process::Output {
        status,
        stdout: read(&mut out)?,
        stderr: read(&mut err)?,
    })
}

/// Makes this process the reaper of its children's trees, as a launcher is, and for the real
/// `systemd` backend checks that a user manager can make units, because a test that cannot reach
/// one cannot pass.
fn prepare(subject: Subject) {
    let reaper = group::reaper::Reaper::start().expect("this process reaps its children's trees");
    std::mem::forget(reaper);
    if subject == Subject::GroupFollower {
        let group = rustix::process::getpgid(None).expect("this process's group");
        assert_ne!(
            u32::try_from(group.as_raw_nonzero().get()).ok(),
            Some(std::process::id()),
            "the follower does not lead its group"
        );
    }
}

/// Why `subject` cannot run on this host, so its tests are skipped with the reason printed: the
/// real `systemd` backend needs a user manager that can make units.
fn unavailable(subject: Subject) -> Option<String> {
    if subject != Subject::Systemd {
        return None;
    }
    match systemd::cgroup::manager::state() {
        Ok(true) => None,
        Ok(false) => Some("no user manager here can make units".into()),
        Err(why) => Some(format!("the user manager could not be checked: {why}")),
    }
}
