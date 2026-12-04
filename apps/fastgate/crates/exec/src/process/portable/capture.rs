//! Bounded tool capture over the platform process-tree supervisor.

#[path = "../capture/budget.rs"]
mod budget;
#[path = "lines.rs"]
mod lines;
pub use lines::{Stream, stream};

use super::owned::{self, WorkPhase};
use crate::supervisor::{self, Retirement, Tree, Usage};
use fastgate_diag::Diagnostic;
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    path::Path,
    process::{Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

pub use budget::{ByteBudget, MAX_OUTPUT};
pub const GRACE: Duration = Duration::from_secs(2);
pub const CASE_LEASE_ENV: &str = "FASTGATE_LEASE_CASE";
const POLL: Duration = Duration::from_millis(5);

#[derive(Debug)]
pub enum Failed {
    Start(String),
    Refused(Box<Diagnostic>),
    Timeout(Duration),
    Incomplete(String),
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub struct RawOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub leaked: bool,
}

pub type WorkCheck<'a> = &'a (
        dyn Fn(
    WorkPhase,
    Option<Instant>,
    &mut dyn FnMut() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()>
            + Sync
    );

#[derive(Clone, Copy)]
pub struct Producer(supervisor::Identity);

impl Producer {
    pub fn identity(self) -> (u32, u64) {
        (self.0.pid, self.0.birth)
    }
}

pub struct RetiredProducer(Producer);

impl RetiredProducer {
    pub fn producer(self) -> Producer {
        self.0
    }
}

#[derive(Clone, Copy)]
pub enum Reservation {
    Base,
    Funded,
    Uncertain,
}

pub trait CompilerCpu: Sync {
    fn reserve(&self, producer: Producer, deadline: Instant) -> fastgate_diag::Result<Reservation>;
    fn handoff(
        &self,
        producer: Producer,
        reservation: Reservation,
        deadline: Instant,
        check: WorkCheck<'_>,
        open: &mut dyn FnMut(u32) -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>;
    fn retired(&self, producer: RetiredProducer, deadline: Instant) -> fastgate_diag::Result<()>;
    fn warn(&self, cause: String);
}

pub struct Session {
    folder: tempfile::TempDir,
}

impl Session {
    pub fn new() -> Result<Self, Failed> {
        Ok(Self {
            folder: tempfile::tempdir().map_err(start)?,
        })
    }

    pub fn under(
        slice: Option<&Path>,
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        if slice.is_some() {
            return Err(Failed::Start("cgroup placement requires Linux".into()));
        }
        Self::in_lease_tree(register)
    }

    pub fn in_lease_tree(
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        let session = Self::new()?;
        register(session.folder.path()).map_err(Failed::Start)?;
        Ok(session)
    }

    pub fn run(
        &self,
        command: &Command,
        isolated: bool,
        input: Vec<u8>,
        limit: Duration,
        bytes: usize,
    ) -> Result<Output, Failed> {
        self.run_checked(command, isolated, input, limit, bytes, None)
    }

    pub fn run_checked(
        &self,
        command: &Command,
        isolated: bool,
        input: Vec<u8>,
        limit: Duration,
        bytes: impl Into<ByteBudget>,
        check: Option<WorkCheck<'_>>,
    ) -> Result<Output, Failed> {
        let deadline = deadline_after(limit)?;
        let mut command = copy_command(command, isolated)?;
        let result = collect_checked(&mut command, input, deadline, GRACE, bytes.into(), check)?;
        if result.finished.timed_out {
            return Err(Failed::Timeout(limit));
        }
        if result.finished.leaked {
            return Err(Failed::Incomplete("the tool left processes behind".into()));
        }
        Ok(Output {
            code: result.finished.status.code(),
            stdout: String::from_utf8_lossy(&result.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&result.stderr).into_owned(),
        })
    }

    pub fn run_redirected(
        &self,
        command: &Command,
        limit: Duration,
        [stdout, stderr]: [Stdio; 2],
        check: WorkCheck<'_>,
    ) -> (Result<Option<i32>, Failed>, Option<Duration>) {
        let result = (|| {
            let deadline = deadline_after(limit)?;
            let mut command = copy_command(command, false)?;
            command.stdin(Stdio::null()).stdout(stdout).stderr(stderr);
            let mut child = start_tree(&mut command, deadline, Some(check))?;
            wait(&mut child, deadline, GRACE, &mut || Ok(()))
        })();
        match result {
            Ok(finished) if finished.timed_out => {
                (Err(Failed::Timeout(limit)), Some(finished.wall))
            }
            Ok(finished) if finished.leaked => (
                Err(Failed::Incomplete("the tool left processes behind".into())),
                Some(finished.wall),
            ),
            Ok(finished) => (Ok(finished.status.code()), Some(finished.wall)),
            Err(error) => (Err(error), None),
        }
    }

    pub fn run_compiler(
        &self,
        command: &Command,
        limit: Duration,
        bytes: ByteBudget,
        check: WorkCheck<'_>,
        cpu: &dyn CompilerCpu,
        _checker_arg: usize,
    ) -> Result<Output, Failed> {
        cpu.warn("Compiler CPU loans require a verified Linux cgroup".into());
        self.run_checked(command, false, Vec::new(), limit, bytes, Some(check))
    }
}

pub fn capture_case(
    command: Command,
    deadline: Instant,
    grace: Duration,
    bytes: ByteBudget,
) -> Result<RawOutput, Failed> {
    let limit = deadline.saturating_duration_since(Instant::now());
    let mut command = copy_command(&command, false)?;
    let captured = collect(&mut command, Vec::new(), deadline, grace, bytes)?;
    if captured.finished.timed_out {
        return Err(Failed::Timeout(limit));
    }
    Ok(RawOutput {
        status: captured.finished.status,
        stdout: captured.stdout,
        stderr: captured.stderr,
        leaked: captured.finished.leaked,
    })
}

pub struct Captured {
    pub finished: Finished,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub struct Finished {
    pub status: ExitStatus,
    pub wall: Duration,
    pub timed_out: bool,
    pub leaked: bool,
    pub usage: Usage,
}

/// Collect bounded output from an already prepared portable command.
pub fn collect(
    command: &mut Command,
    input: Vec<u8>,
    deadline: Instant,
    grace: Duration,
    budget: ByteBudget,
) -> Result<Captured, Failed> {
    collect_checked(command, input, deadline, grace, budget, None)
}

pub fn collect_checked(
    command: &mut Command,
    input: Vec<u8>,
    deadline: Instant,
    grace: Duration,
    budget: ByteBudget,
    check: Option<WorkCheck<'_>>,
) -> Result<Captured, Failed> {
    command
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = start_tree(command, deadline, check)?;
    let stdout = read_pipe(child.stdout.take().expect("piped stdout"), budget.clone())?;
    let stderr = read_pipe(child.stderr.take().expect("piped stderr"), budget)?;
    let writer = child
        .stdin
        .take()
        .map(|mut pipe| {
            let (send, receive) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("fastgate-pipe-input".into())
                .spawn(move || drop(send.send(pipe.write_all(&input))))
                .map_err(start)?;
            Ok::<_, Failed>(receive)
        })
        .transpose()?;
    let finished = wait(&mut child, deadline, grace, &mut || Ok(()))?;
    let close = Instant::now() + GRACE;
    if !finished.timed_out
        && let Some(writer) = writer
    {
        recv(writer, close)?;
    }
    Ok(Captured {
        finished,
        stdout: recv(stdout, close)?,
        stderr: recv(stderr, close)?,
    })
}

fn wait(
    tree: &mut Tree,
    deadline: Instant,
    grace: Duration,
    observe: &mut dyn FnMut() -> Result<(), Failed>,
) -> Result<Finished, Failed> {
    let result = monitor(tree, deadline, grace, observe);
    if result.is_err() {
        settle(tree);
    }
    result
}

fn monitor(
    tree: &mut Tree,
    deadline: Instant,
    grace: Duration,
    observe: &mut dyn FnMut() -> Result<(), Failed>,
) -> Result<Finished, Failed> {
    let start = Instant::now();
    let timed_out = loop {
        let now = Instant::now();
        if owned::stopping() {
            return Err(Failed::Incomplete("the tool was interrupted".into()));
        }
        if tree.try_wait().map_err(incomplete)?.is_some() || now >= deadline {
            break now >= deadline;
        }
        observe()?;
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(now)));
    };
    let wall = start.elapsed();
    let leaked = !timed_out && !retire(tree, grace, observe)?;
    if timed_out || leaked {
        tree.stop().map_err(incomplete)?;
        if !retire(tree, GRACE, observe)? {
            owned::block_launches();
            return Err(Failed::Incomplete(
                "the tool's process tree did not prove retirement".into(),
            ));
        }
    }
    let status = tree
        .try_wait()
        .map_err(incomplete)?
        .ok_or_else(|| Failed::Incomplete("the tool has no verified exit status".into()))?;
    Ok(Finished {
        status,
        wall,
        timed_out,
        leaked,
        usage: tree.usage(),
    })
}

fn retire(
    tree: &mut Tree,
    grace: Duration,
    observe: &mut dyn FnMut() -> Result<(), Failed>,
) -> Result<bool, Failed> {
    let deadline = deadline_after(grace)?;
    loop {
        observe()?;
        let next = (Instant::now() + POLL).min(deadline);
        if tree.retire(next).map_err(incomplete)? == Retirement::Proved {
            return Ok(true);
        }
        if owned::stopping() || Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
}

fn settle(tree: &mut Tree) {
    #[cfg(target_os = "macos")]
    let stopped = tree.stop_local();
    #[cfg(windows)]
    let stopped = tree.stop();
    if stopped.is_err() || !matches!(tree.retire(Instant::now() + GRACE), Ok(Retirement::Proved)) {
        owned::block_launches();
    }
}

fn copy_command(source: &Command, isolated: bool) -> Result<Command, Failed> {
    let args: Vec<_> = source.get_args().map(OsString::from).collect();
    let mut command = supervisor::command(source.get_program(), &args).map_err(start)?;
    if isolated {
        command.env_clear();
    }
    if let Some(cwd) = source.get_current_dir() {
        command.current_dir(cwd);
    }
    for (key, value) in source.get_envs() {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
    Ok(command)
}

fn start_tree(
    command: &mut Command,
    deadline: Instant,
    check: Option<WorkCheck<'_>>,
) -> Result<Tree, Failed> {
    let gate = || {
        if owned::stopping() || owned::launches_blocked() || Instant::now() >= deadline {
            return Err(Failed::Start("the producer's start window closed".into()));
        }
        Ok(())
    };
    gate()?;
    let Some(check) = check else {
        return Tree::spawn(command, None).map_err(start);
    };
    check(WorkPhase::Preflight, Some(deadline), &mut || Ok(())).map_err(Failed::Refused)?;
    let mut child = None;
    let granted = check(WorkPhase::Handoff, Some(deadline), &mut || {
        if child.is_some() {
            return Err(launch_fault("the producer start was requested twice"));
        }
        gate().map_err(|_| launch_fault("the producer's start window closed"))?;
        child = Some(Tree::spawn(command, None).map_err(|why| launch_fault(&why.to_string()))?);
        Ok(())
    });
    if let Err(fault) = granted {
        if let Some(tree) = &mut child {
            settle(tree);
        }
        return Err(Failed::Refused(fault));
    }
    child.ok_or_else(|| Failed::Start("the producer's start was not authorized".into()))
}

fn launch_fault(cause: &str) -> Box<Diagnostic> {
    Diagnostic::error(&fastgate_diag::codes::run::CANNOT_START, cause).into()
}

fn deadline_after(limit: Duration) -> Result<Instant, Failed> {
    Instant::now()
        .checked_add(limit)
        .ok_or_else(|| Failed::Start("the producer deadline overflowed".into()))
}

fn read_pipe(
    reader: impl Read + Send + 'static,
    budget: ByteBudget,
) -> Result<Receiver<io::Result<Vec<u8>>>, Failed> {
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("fastgate-pipe-output".into())
        .spawn(move || drop(send.send(read_bounded(reader, budget))))
        .map_err(start)?;
    Ok(receive)
}

fn read_bounded(mut reader: impl Read, budget: ByteBudget) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut excess = false;
    let mut buffer = [0; 8192];
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if !excess && budget.charge(count) {
            output.extend_from_slice(&buffer[..count]);
        } else {
            excess = true;
        }
    }
    if excess {
        return Err(io::Error::other("the captured output exceeded its budget"));
    }
    Ok(output)
}

fn recv<T>(pipe: Receiver<io::Result<T>>, deadline: Instant) -> Result<T, Failed> {
    pipe.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(incomplete)?
        .map_err(incomplete)
}

fn start(error: impl std::fmt::Display) -> Failed {
    Failed::Start(error.to_string())
}

fn incomplete(error: impl std::fmt::Display) -> Failed {
    Failed::Incomplete(error.to_string())
}
