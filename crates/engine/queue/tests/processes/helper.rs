//! The other side of each test: this test binary, started again as a child with `FGQ_MODE` set,
//! plays one run of another worktree. It signals each step by writing a file in the test's folder.

use super::held;
use fastgate_base::RunId;
use fastgate_base::amount::Amount;
use fastgate_queue::{Probe, Queue, Store};
use fastgate_schedule::Machine;
use fastgate_schedule::{Ask, Cap, Class, Limits, Priority, Request, Wait};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

pub(super) const GIB: u64 = 1 << 30;

/// 8 threads and 64 GiB, all free; no reserve, so the budget is 8 threads.
pub(super) fn queue(root: &Path) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(0)),
        memory_floor: Amount::Count(GIB),
        disk_floor: Amount::Count(0),
        starve_after: Duration::from_secs(600),
    };
    let mut q = Queue::new(Store::at(&root.join("queue")).expect("store"), limits);
    q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    let mut private_probe = OsString::from(fastgate_base::env::PRIVATE_QUEUE_ENV);
    private_probe.push("=");
    private_probe.push(root.as_os_str());
    q.launcher = Some(
        [OsString::from("/usr/bin/env"), private_probe]
            .into_iter()
            .chain(launcher())
            .collect(),
    );
    // A helper reads the test's own memory reading when the test wrote one, and runs without
    // systemd when the test asks.
    if root.join("meminfo").exists() {
        q.meminfo = root.join("meminfo");
    }
    q.scopes = std::env::var_os("FGQ_PLAIN").is_none();
    q
}

/// fastgate's own launcher, run by this test binary, which is not fastgate: the helper test
/// calls it for the arguments after `fgq-launch`.
pub(super) fn launcher() -> Vec<OsString> {
    let exe = std::env::current_exe().expect("this test binary");
    [exe.into_os_string()]
        .into_iter()
        .chain(
            [
                "--exact",
                "processes::helper",
                "--quiet",
                "--test-threads=1",
                "--",
                "fgq-launch",
            ]
            .map(OsString::from),
        )
        .collect()
}

pub(super) fn request(run: &str, project: &str, class: Class, threads: u32) -> Request {
    Request {
        run: RunId::new(run).expect("id"),
        project: project.into(),
        worktree: PathBuf::from("/w"),
        target: "t".into(),
        class,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: threads,
            threads_max: threads,
            memory: GIB,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        expected_ms: None,
        memory_estimate: None,
        checkout_cap: Cap::default(),
    }
}

/// What the child does.
#[derive(Debug, Clone, Copy)]
pub(super) enum Mode {
    /// Take a lease, then sleep until killed.
    Hold,
    /// Take a lease, start `sleep` that inherits it, and exit.
    HoldChild,
    /// As `HoldChild`, after the command starts a leaf in a session, and so a process group, of
    /// its own, and writes the leaf's process ID to `leaf-pid`.
    HoldLeaf,
    /// Wait for a lease, then exit at once.
    Wait,
    /// Ask once with `--no-wait`.
    NoWait,
    /// Take the admission lock, then sleep until killed.
    Admission,
    /// Take a lease, launch `sleep` that closes its copy of the lease, and exit.
    HoldClosed,
    /// Take a lease, launch a socket-held command and write how it ends.
    Run,
    /// Inside a run: claim 2 connections per thread of the pool `pg`, which holds 4, without
    /// waiting; write the exit code, and stay while `FGQ_STAY` is set.
    Claim,
    /// Start a descendant in its own session.
    Detached,
    ManagerAppears,
    WaitMemory,
    InterruptAtGate,
}

/// A helper child, killed when the test lets go of it, so a failed test leaves no process behind.
pub(super) struct Kid(pub Child);

impl Drop for Kid {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Kid {
    pub(super) fn code(&mut self) -> Option<i32> {
        self.0.wait().expect("the helper exits").code()
    }
}

/// A starter and its independently supervised descendant share a fixture-owned shutdown.
pub(super) struct Descendant {
    pub gate: held::Gate,
    pub starter: Kid,
    pub slice: held::SliceCleanup,
}

pub(super) fn descendant(root: &Path, threads: u32, plain: bool) -> Descendant {
    held_command(root, Mode::HoldChild, "h", threads, plain)
}

/// Waits up to 20 s for the process ID written to `file`.
pub(super) fn await_pid(file: &Path) -> u32 {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(pid) = std::fs::read_to_string(file)
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            return pid;
        }
        assert!(Instant::now() < end, "{} was never written", file.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// As [`descendant`] with no systemd, its command having started a leaf in a process group of
/// its own.
pub(super) fn descendant_with_leaf(root: &Path, threads: u32) -> Descendant {
    held_command(root, Mode::HoldLeaf, "h", threads, true)
}

pub(super) fn running_command(root: &Path, threads: u32) -> Descendant {
    held_command(root, Mode::Run, "r", threads, false)
}

fn held_command(root: &Path, mode: Mode, run: &str, threads: u32, plain: bool) -> Descendant {
    let (argv, vars) = helper_command(root, mode, run, "p", Class::Suite, threads);
    let (gate, input) = held::Gate::new();
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .envs(vars)
        .env(fastgate_base::env::PRIVATE_QUEUE_ENV, root)
        .stdin(input);
    if plain {
        command.env("FGQ_PLAIN", "1");
    }
    let record = queue(root)
        .store
        .lease_path(&RunId::new(run).expect("fixture run"))
        .with_extension("run");
    let slice = held::SliceCleanup::new(record);
    let starter = Kid(command.spawn().expect("start descendant fixture"));
    let mut held = Descendant {
        gate,
        starter,
        slice,
    };
    held.gate.ready_with_starter(&mut held.starter.0);
    held.slice.remember();
    held
}

/// A direct launch must also be reaped when a fixture assertion fails.
pub(super) struct HeldLaunch {
    pub gate: held::Gate,
    started: Option<Box<fastgate_queue::Started>>,
}

impl HeldLaunch {
    pub(super) fn new(started: Box<fastgate_queue::Started>, gate: held::Gate) -> Self {
        Self {
            gate,
            started: Some(started),
        }
    }

    pub(super) fn started(&self) -> &fastgate_queue::Started {
        self.started.as_deref().expect("the launched command")
    }

    pub(super) fn wait(mut self) -> fastgate_diag::Result<fastgate_queue::Finished> {
        self.started.take().expect("the launched command").wait()
    }
}

impl Drop for HeldLaunch {
    fn drop(&mut self) {
        if let Some(started) = self.started.take() {
            self.gate.stop();
            let _ = started.wait();
        }
    }
}

/// Starts this test binary as a child in `mode`, for run `run` of `project` asking `threads`.
pub(super) fn spawn(
    root: &Path,
    mode: Mode,
    run: &str,
    project: &str,
    class: Class,
    threads: u32,
) -> Kid {
    spawn_env(root, mode, run, project, class, threads, &[])
}

pub(super) fn spawn_env(
    root: &Path,
    mode: Mode,
    run: &str,
    project: &str,
    class: Class,
    threads: u32,
    env: &[(&str, &str)],
) -> Kid {
    let (argv, vars) = helper_command(root, mode, run, project, class, threads);
    Command::new(&argv[0])
        .args(&argv[1..])
        .envs(vars)
        .envs(env.iter().copied())
        .spawn()
        .map(Kid)
        .expect("the helper starts")
}

/// The command line and variables that start this test binary as a helper.
pub(super) fn helper_command(
    root: &Path,
    mode: Mode,
    run: &str,
    project: &str,
    class: Class,
    threads: u32,
) -> (Vec<OsString>, Vec<(String, String)>) {
    let class = match class {
        Class::Edit => "edit",
        Class::Suite => "suite",
    };
    let exe = std::env::current_exe().expect("this test binary");
    let argv = [exe.into_os_string()]
        .into_iter()
        .chain(
            [
                "--exact",
                "processes::helper",
                "--nocapture",
                "--test-threads=1",
            ]
            .map(OsString::from),
        )
        .collect();
    let vars = [
        ("FGQ_MODE", format!("{mode:?}")),
        ("FGQ_ROOT", root.display().to_string()),
        ("FGQ_RUN", run.to_owned()),
        ("FGQ_PROJECT", project.to_owned()),
        ("FGQ_CLASS", class.to_owned()),
        ("FGQ_THREADS", threads.to_string()),
    ];
    (argv, vars.map(|(k, v)| (k.to_owned(), v)).to_vec())
}

/// Waits until `root/<name>` exists, and returns what it holds.
pub(super) fn await_file(root: &Path, name: &str) -> String {
    let path = root.join(name);
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if let Ok(text) = std::fs::read_to_string(&path) {
            return text;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{} never appeared", path.display());
}

/// Whether `root/<name>` appears within `wait`.
pub(super) fn appears(root: &Path, name: &str, wait: Duration) -> bool {
    let end = Instant::now() + wait;
    loop {
        if root.join(name).exists() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn kill9(kid: &mut Kid) {
    kid.0.kill().expect("SIGKILL");
    kid.0.wait().expect("reaped");
}

/// The child's side. Runs only when `FGQ_MODE` is set.
fn lower_memory_at_handoff(args: &[OsString]) {
    if args.first().is_some_and(|arg| arg == "--fastgate-payload")
        && let Some(path) = std::env::var_os("FGQ_LOWER_MEMORY_AT_HANDOFF")
    {
        let path = PathBuf::from(path);
        let next = path.with_extension("low");
        std::fs::write(&next, "MemAvailable: 524288 kB\n").expect("lower reading");
        std::fs::rename(next, path).expect("publish lower reading");
    }
}

fn pause_payload_at_handoff(args: &[OsString]) {
    if args.first().is_some_and(|arg| arg == "--fastgate-payload")
        && let Some(root) = std::env::var_os("FGQ_PAUSE_PAYLOAD")
    {
        let root = PathBuf::from(root);
        std::fs::write(root.join("gate-paused"), "").expect("payload gate is waiting");
        await_file(&root, "gate-release");
    }
}

pub(super) fn run_helper() {
    let args: Vec<OsString> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|a| a == "fgq-launch") {
        lower_memory_at_handoff(&args[at + 1..]);
        pause_payload_at_handoff(&args[at + 1..]);
        std::process::exit(fastgate_queue::launch::launcher(&args[at + 1..]));
    }
    if let Some(at) = args.iter().position(|a| a == "fgq-allocate") {
        allocate(Path::new(&args[at + 1]));
        return;
    }
    if let Some(at) = args.iter().position(|a| a == "fgq-oom-scope") {
        // The external fixture verifies the leaf cap before starting the allocator.
        let bytes = args[at + 1]
            .to_str()
            .expect("allocation")
            .parse()
            .expect("bytes");
        std::hint::black_box(vec![0x42_u8; bytes]);
        return;
    }
    let Ok(mode) = std::env::var("FGQ_MODE") else {
        return;
    };
    let var = |k: &str| std::env::var(k).expect(k);
    let root = PathBuf::from(var("FGQ_ROOT"));
    let run = var("FGQ_RUN");
    let class = match var("FGQ_CLASS").as_str() {
        "edit" => Class::Edit,
        "suite" => Class::Suite,
        other => panic!("unknown fixture class {other}"),
    };
    let threads: u32 = var("FGQ_THREADS").parse().expect("threads");
    let q = queue(&root);
    let req = request(&run, &var("FGQ_PROJECT"), class, threads);
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).expect("signal");
    match mode.as_str() {
        "InterruptAtGate" => {
            use fastgate_queue::launch::{Interrupt, StartWait};
            use fastgate_queue::{Ended, Launch};

            let mut lease = q
                .enclosing()
                .expect("look up parent")
                .expect("inherited lease");
            let interrupt = Interrupt::catch().expect("catch foreground interrupt");
            let Launch::Started(started) = lease
                .launch_observed(
                    &[
                        "touch".into(),
                        root.join("unexpected-payload").into_os_string(),
                    ],
                    StartWait::Unlimited,
                    &interrupt,
                    |cmd| {
                        cmd.env("FGQ_PAUSE_PAYLOAD", &root);
                    },
                )
                .expect("launcher starts")
            else {
                panic!("the already-started launcher must report cancellation");
            };
            let finished = started
                .wait_observed(&interrupt, |_| {})
                .expect("wait for retirement");
            assert!(interrupt.requested());
            assert_eq!(finished.ended, Ended::Cancelled(None));
            write("inherited-not-run", "");
            std::process::exit(130);
        }
        "WaitMemory" => {
            let mut lease = q.admit(req, Wait::No, &mut |_| {}).expect("admitted");
            let result = lease
                .launch_with_memory_wait(
                    &[
                        "touch".into(),
                        root.join("payload-started").into_os_string(),
                    ],
                    fastgate_queue::launch::StartWait::Unlimited,
                    |_| {},
                )
                .expect("staged");
            let fastgate_queue::Launch::Started(started) = result else {
                panic!("unexpected cancellation");
            };
            let _ = started.wait();
        }
        "Admission" => {
            let _lock = q.store.admission().expect("admission");
            write(&format!("ready-{run}"), "");
            std::thread::sleep(Duration::from_secs(600));
        }
        "ManagerAppears" => {
            use std::os::unix::fs::PermissionsExt;
            let mut lease = q.admit(req, Wait::No, &mut |_| {}).expect("admitted");
            let fake = root.join("systemd-run");
            std::fs::write(&fake, "#!/bin/sh\nexit 99\n").expect("manager client restored");
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700))
                .expect("client");
            let fastgate_queue::Launch::Started(started) = lease
                .launch(&["/bin/true".into()], |_| {})
                .expect("planned fallback starts")
            else {
                panic!("unexpected cancel")
            };
            assert!(matches!(started.wait().expect("settled").ended,
                fastgate_queue::Ended::Exited(s) if s.success()));
        }
        "Detached" => {
            // The launcher's subreaper owns this child after the helper exits.
            #[allow(clippy::zombie_processes)]
            let _detached = Command::new("setsid")
                .args(["sh", "-c", "echo $$ > detached-pid; exec sleep 60"])
                .current_dir(&root)
                .spawn()
                .expect("detached process");
            await_file(&root, "detached-pid");
        }
        "Claim" => claim(&q, req, &root, &run),
        "NoWait" => {
            let code = match q.admit(req, Wait::No, &mut |_| {}) {
                Ok(lease) => i32::from(lease.is_inherited()) + 10,
                Err(d) => {
                    eprintln!("{}", d.code.id);
                    i32::from(d.exit_code())
                }
            };
            std::process::exit(code);
        }
        _ => hold(&q, req, &mode, &root, &run, write),
    }
}

fn hold(q: &Queue, req: Request, mode: &str, root: &Path, run: &str, write: impl Fn(&str, &str)) {
    let mut lease = match q.admit(req, Wait::yes(), &mut |_| {}) {
        Ok(lease) => lease,
        Err(d) => std::process::exit(i32::from(d.exit_code())),
    };
    write(&format!("started-{run}"), &lease.threads().to_string());
    match mode {
        "HoldClosed" => {
            let argv = ["sh", "-c", "exec sleep 600"].map(OsString::from);
            let fastgate_queue::Launch::Started(started) =
                lease.launch(&argv, |_| {}).expect("launches")
            else {
                std::process::exit(3);
            };
            write(&format!("child-{run}"), &command_pid(&started).to_string());
        }
        "Run" | "HoldChild" | "HoldLeaf" => {
            let script = if mode == "HoldLeaf" {
                let leaf = root.join("leaf-pid");
                let leaf = leaf.to_str().expect("a UTF-8 fixture path");
                format!(
                    "setsid sleep 60 & echo $! > '{leaf}.tmp'; mv '{leaf}.tmp' '{leaf}'; {}",
                    held::hold_script()
                )
            } else {
                held::hold_script()
            };
            let argv = ["/bin/bash".into(), "-c".into(), script.into()];
            let started = launch_held(&mut lease, &argv);
            if mode != "Run" {
                // The command must outlive this helper, so it is never waited on.
                await_descendant(*started);
            } else {
                let finished = started.wait().expect("the held command settles");
                write(&format!("ended-{run}"), &format!("{:?}", finished.ended));
                assert!(
                    !matches!(finished.ended, fastgate_queue::Ended::NotRun(_)),
                    "the held command could not start: {:?}",
                    finished.ended
                );
            }
        }
        "Hold" => std::thread::sleep(Duration::from_secs(600)),
        _ => {}
    }
    let _ = root;
}

fn launch_held(
    lease: &mut fastgate_queue::Lease,
    argv: &[OsString],
) -> Box<fastgate_queue::Started> {
    use fastgate_queue::launch::StartWait;

    match lease
        .launch_with_memory_wait(argv, StartWait::For(Duration::from_secs(45)), |_| {})
        .expect("launches within the fixture budget")
    {
        fastgate_queue::Launch::Started(started) => started,
        fastgate_queue::Launch::Cancelled => std::process::exit(3),
    }
}

/// Confirm the descendant or report the launch result if the launcher ended first.
fn await_descendant(started: fastgate_queue::Started) -> u32 {
    use fastgate_queue::machine::procs::{exited_within, pin};

    let launcher = pin(started.pid()).expect("pin launcher");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(pid) = started.command_pid() {
            return pid;
        }
        if exited_within(&launcher, Duration::from_millis(10)).expect("poll launcher") {
            panic!(
                "launcher ended before the child started: {:?}",
                started.wait()
            );
        }
        assert!(Instant::now() < deadline, "launcher never reported a child");
    }
}

/// The started command's own process ID, once its launcher has written it.
pub(super) fn command_pid(started: &fastgate_queue::Started) -> u32 {
    command_identity(started).0
}

pub(super) fn command_identity(started: &fastgate_queue::Started) -> (u32, u64) {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if let Some(identity) = started.command_identity() {
            return identity;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the launcher never said the command started");
}

fn claim(q: &Queue, req: Request, root: &Path, run: &str) {
    let mut req = req;
    req.ask = req.ask.connections("pg", 2, 4).expect("a pool");
    let result = root.join(format!("claim-{run}"));
    // The reader treats the first readable file as the complete result.
    let publish = |code: i32| {
        let _written = fastgate_base::fs::atomic::write(&result, code.to_string().as_bytes())
            .expect("publish claim result");
    };
    let code = match q.admit(req, Wait::No, &mut |_| {}) {
        Ok(_lease) => {
            publish(11);
            if std::env::var_os("FGQ_STAY").is_some() {
                std::thread::sleep(Duration::from_secs(600));
            }
            11
        }
        Err(d) => {
            let code = i32::from(d.exit_code());
            publish(code);
            code
        }
    };
    std::process::exit(code);
}

// Touch at most 8 MiB. The fixture's reading crosses the floor after 4 MiB independently
// of the host's available memory. If the floor fails, the payload still exits at its cap.
fn allocate(meminfo: &Path) {
    let mut chunks = Vec::new();
    for i in 0..8 {
        chunks.push(vec![1u8; 1 << 20]);
        std::hint::black_box(&chunks);
        if i == 3 {
            let next = meminfo.with_extension("new");
            std::fs::write(&next, "MemAvailable: 524288 kB\n").expect("low fixture reading");
            std::fs::rename(next, meminfo).expect("publish fixture reading");
        }
    }
    std::hint::black_box(&chunks);
    std::thread::park_timeout(Duration::from_secs(5));
    std::hint::black_box(&chunks);
}
