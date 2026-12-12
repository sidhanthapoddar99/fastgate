//! The payload gate where no abstract socket with peer credentials can carry it. The launcher makes
//! the run's unit through this host's isolation backend, records it, and starts the payload in it
//! only once the start is authorized, so nothing of the payload runs before then: there is no gate
//! process, because nothing is started early.
//!
//! On Windows the unit is a named run Job the launcher holds the only handle of and stays outside
//! of, so ending the Job never ends the launcher and the kernel ends the tree if the launcher dies.
//! The payload is started inside it suspended, then let run, and its output is copied to the
//! launcher's own. On macOS the unit is the session the launcher leads; the payload starts as the
//! leader of a process group inside it, made in its spawn.
//!
//! No starter's interrupt reaches the launcher through a socket here. A starter that is
//! interrupted marks the run cancelled, which the launcher reads before it authorizes the start.

use fastgate_base::deadline::MonotonicDeadline;
use fastgate_exec::isolation::handle::{Census, Handle};
use fastgate_exec::isolation::spec::{Level, UnitName, UnitSpec};
use fastgate_exec::isolation::stop::StopStep;
use fastgate_exec::isolation::{Backend, Unit};
use std::ffi::OsString;
use std::io;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub(crate) const PAYLOAD: &str = "--fastgate-payload";
pub(crate) const FOREGROUND: &str = "--fastgate-foreground";
pub(crate) const SPAWN_TIMEOUT: Duration = Duration::from_secs(3);
/// The backend's unit keeps its own account of its members, so no group witness is written.
pub(crate) const GROUP_WITNESS: bool = false;
const POLL: Duration = Duration::from_millis(5);

/// The run's unit, shared by the gate, the payload and the launcher's watch.
pub(crate) type LeaseUnit = Arc<Unit>;

/// The handle of the run's unit this launcher made, once it made one.
static OWN: OnceLock<Handle> = OnceLock::new();

/// Makes the run's unit through this host's backend, before anything of the run is started.
pub(crate) fn lease_unit(
    ask: impl FnOnce() -> Result<crate::machine::units::LeaseAsk, String>,
    deadline: Instant,
) -> Result<Option<LeaseUnit>, String> {
    let ask = ask()?;
    let spec = UnitSpec {
        name: UnitName {
            registration: ask.registration,
            level: Level::Lease,
        },
        memory: Some(ask.memory),
        memory_soft: None,
        swap_off: false,
        cpu: Some(ask.class),
        io_accounting: false,
        deadline,
    };
    let unit = Backend::host()?
        .create(None, &spec, &|_| Ok(()))
        .map_err(|fault| format!("the run's unit could not be made: {}", fault.why()))?;
    OWN.set(unit.handle().clone())
        .map_err(|_| "this launcher already made a unit for its run".to_owned())?;
    Ok(Some(Arc::new(unit)))
}

/// The handle of the unit this launcher made for its run, which its launch record names.
pub(crate) fn own_unit() -> Option<Handle> {
    OWN.get().cloned()
}

/// Starts the launcher itself, unless `permitted` says the start was withdrawn first.
pub(crate) fn spawn_if(
    mut cmd: Command,
    deadline: Option<Instant>,
    permitted: impl FnOnce() -> bool + Send + 'static,
) -> io::Result<Child> {
    if deadline.is_some_and(|end| Instant::now() >= end) {
        return Err(timeout());
    }
    if !permitted() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "the start was withdrawn before the launcher ran",
        ));
    }
    cmd.spawn()
}

/// A launcher that never received startup permission must exit before its room is given back. It
/// is this process's own unreaped child, so its ID cannot pass to another process before the wait
/// here reaps it.
pub(crate) fn retire_unsubmitted(mut child: Child, deadline: Option<Instant>) -> io::Result<()> {
    let limit = deadline.map_or(SPAWN_TIMEOUT, |end| {
        SPAWN_TIMEOUT.min(end.saturating_duration_since(Instant::now()))
    });
    child.kill()?;
    let end = Instant::now() + limit;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= end {
            let _ = std::thread::Builder::new().spawn(move || child.wait());
            return Err(timeout());
        }
        fastgate_base::trace::record_poll_wakeup();
        std::thread::sleep(POLL);
    }
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "launch handoff deadline elapsed")
}

/// The starter's side of the foreground permission. Nothing listens here: the starter's interrupt
/// reaches the launcher as the run's cancel mark, so the launcher never asks.
#[derive(Debug)]
pub(crate) struct Foreground {
    pub(crate) name: String,
}

impl Foreground {
    pub(crate) fn listen(ack: &std::path::Path, asked: Arc<AtomicBool>) -> io::Result<Self> {
        let _ = asked;
        let (_, nonce) = crate::launch::ack_name(ack)
            .split_once('+')
            .ok_or_else(|| io::Error::other("the receipt has no launch nonce"))?;
        Ok(Self {
            name: format!("fastgate-start-{}-{nonce}", std::process::id()),
        })
    }

    /// No launcher asks here, so the decision counts as delivered.
    pub(crate) fn answer(&self, launcher: u32) -> io::Result<bool> {
        let _ = launcher;
        Ok(true)
    }

    pub(crate) fn exited_within(
        &self,
        pinned: &crate::machine::procs::Pinned,
        wait: Duration,
    ) -> io::Result<bool> {
        crate::machine::procs::exited_within(pinned, wait).map_err(io::Error::other)
    }
}

/// The launcher's side of the foreground permission: the starter's interrupt arrives as the
/// cancel mark, which the launcher reads under admission just before it authorizes the start.
pub(crate) fn foreground_permits(name: &str, deadline: Option<Instant>) -> io::Result<bool> {
    let _ = name;
    if deadline.is_some_and(|end| Instant::now() >= end) {
        return Err(timeout());
    }
    Ok(true)
}

/// The launcher's side of the payload gate: the run's unit, ready to take the payload. A launch
/// inside an enclosing run has none: its payload is a plain child, inside the enclosing run's
/// unit as every process it starts is.
pub(crate) struct Handoff {
    unit: Option<LeaseUnit>,
}

impl Handoff {
    pub(crate) fn prepare(receipt: &std::path::Path, unit: Option<LeaseUnit>) -> io::Result<Self> {
        let _ = receipt;
        Ok(Self { unit })
    }

    /// The payload's own command: it is started in the unit directly, with no gate before it.
    pub(crate) fn command(&self, launcher: &[OsString], argv: &[OsString]) -> Command {
        let _ = launcher;
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        cmd
    }

    /// The payload, not yet started, bound to the run's unit.
    pub(crate) fn spawn(&self, cmd: Command, deadline: Option<Instant>) -> io::Result<Payload> {
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(timeout());
        }
        Ok(Payload {
            unit: self.unit.clone(),
            slot: Arc::new(Mutex::new(Slot::Waiting(Box::new(cmd)))),
        })
    }

    pub(crate) fn peer(self, payload: &Payload, deadline: Option<Instant>) -> io::Result<Pending> {
        let _ = deadline;
        Ok(Pending {
            unit: self.unit,
            slot: payload.slot.clone(),
        })
    }
}

/// A gate waiting for its authorization: the payload starts in the unit when it is given.
pub(crate) struct Pending {
    unit: Option<LeaseUnit>,
    slot: Arc<Mutex<Slot>>,
}

impl Pending {
    pub(crate) fn authorize(self) -> io::Result<ExecProof> {
        let mut slot = lock(&self.slot);
        let Slot::Waiting(mut cmd) = std::mem::replace(&mut *slot, Slot::Stopped) else {
            return Err(io::Error::other(
                "the payload was already started or stopped",
            ));
        };
        let released = MonotonicDeadline::after(Duration::ZERO)
            .ok_or_else(|| io::Error::other("the monotonic clock could not be read"))?;
        *slot = Slot::Running(match &self.unit {
            Some(unit) => Run::InUnit(Box::new(os::start(unit, *cmd)?)),
            None => Run::Plain(cmd.spawn()?),
        });
        Ok(ExecProof { released })
    }
}

/// The proof that the payload was started in its unit.
pub(crate) struct ExecProof {
    pub(crate) released: MonotonicDeadline,
}

impl ExecProof {
    /// The payload's program was started by the backend itself, so a start that failed already
    /// failed the authorization.
    pub(crate) fn confirm(self) -> io::Result<bool> {
        Ok(true)
    }
}

enum Slot {
    Waiting(Box<Command>),
    Running(Run),
    Stopped,
}

/// A started payload: in the run's unit, or a plain child inside an enclosing run.
enum Run {
    InUnit(Box<os::Started>),
    Plain(Child),
}

impl Run {
    fn id(&self) -> u32 {
        match self {
            Run::InUnit(started) => started.id(),
            Run::Plain(child) => child.id(),
        }
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match self {
            Run::InUnit(started) => started.try_wait(),
            Run::Plain(child) => child.try_wait(),
        }
    }
}

fn lock(slot: &Mutex<Slot>) -> MutexGuard<'_, Slot> {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The run's payload: started in the run's unit once authorized.
pub(crate) struct Payload {
    unit: Option<LeaseUnit>,
    slot: Arc<Mutex<Slot>>,
}

impl Payload {
    /// The payload's process ID; 0 before it starts.
    pub(crate) fn id(&self) -> u32 {
        match &*lock(&self.slot) {
            Slot::Running(started) => started.id(),
            Slot::Waiting(_) | Slot::Stopped => 0,
        }
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match &mut *lock(&self.slot) {
            Slot::Running(started) => started.try_wait(),
            Slot::Waiting(_) | Slot::Stopped => {
                Err(io::Error::other("the payload was never started"))
            }
        }
    }

    pub(crate) fn wait(&mut self) -> io::Result<ExitStatus> {
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
            fastgate_base::trace::record_poll_wakeup();
            std::thread::sleep(POLL);
        }
    }

    /// The run's unit, which holds the payload and everything it starts, when the launcher made
    /// one.
    pub(crate) fn unit(&self) -> Option<&Unit> {
        self.unit.as_deref()
    }
}

/// Ends a payload that will never be let run, with the whole of the run's unit.
pub(crate) fn stop(child: Payload) {
    let run = std::mem::replace(&mut *lock(&child.slot), Slot::Stopped);
    match (run, &child.unit) {
        (Slot::Running(_), Some(unit)) => {
            let _ = unit.stop(StopStep::Hard);
        }
        (Slot::Running(Run::Plain(mut plain)), None) => {
            let _ = plain.kill();
            let _ = std::thread::Builder::new().spawn(move || plain.wait());
        }
        _ => {}
    }
}

/// Stops a plain payload inside an enclosing run. Only a hard stop reaches it here, so a polite
/// one fails and the stop escalates after its grace.
pub(crate) fn signal_child(child: &Payload, sig: crate::machine::procs::Signal) -> io::Result<()> {
    if sig != crate::machine::procs::Signal::KILL {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "a payload inside an enclosing run has no polite stop here",
        ));
    }
    match &mut *lock(&child.slot) {
        Slot::Running(Run::Plain(plain)) => plain.kill(),
        Slot::Running(Run::InUnit(_)) => match &child.unit {
            Some(unit) => unit
                .stop(StopStep::Hard)
                .map(|_| ())
                .map_err(io::Error::other),
            None => Err(io::Error::other("the payload's unit is gone")),
        },
        Slot::Waiting(_) | Slot::Stopped => Ok(()),
    }
}

/// The footprint sampled and the budget held when the lease's policer killed the payload's work
/// for memory, or `None` when it killed none.
pub(crate) fn policed_kill(payload: &Payload) -> Option<(u64, u64)> {
    payload.unit().and_then(Unit::policed_kill)
}

/// Leaves in `file`, once the run's unit shows no process, the launcher's proof that its unit is
/// empty, where its backend keeps one, so a reader need not wait out a grace after the launcher
/// exits. A payload with no unit of its own, or a backend that keeps no proof, leaves none.
pub(crate) fn note_empty(payload: &Payload, file: &std::path::Path) -> Result<(), String> {
    match payload.unit() {
        Some(unit) => unit.note_empty(file),
        None => Ok(()),
    }
}

/// How many processes the run's unit holds besides the launcher, which never runs inside it.
pub(crate) fn members(unit: &Unit) -> Result<usize, String> {
    match unit.census() {
        Census::Empty(_) => Ok(0),
        Census::Populated { members } => Ok(members.map_or(1, |n| n as usize)),
        Census::Unreadable(why) => Err(why),
    }
}

/// The payload gate's own process. None is started here, so a call to it is malformed.
pub(crate) fn run(args: &[OsString]) -> i32 {
    let _ = args;
    2
}

#[cfg(windows)]
mod os {
    use fastgate_exec::isolation::job::JobChild;
    use fastgate_exec::isolation::{Backend, Unit};
    use std::io;
    use std::os::windows::process::ExitStatusExt;
    use std::process::{Command, ExitStatus};

    pub(super) struct Started {
        child: JobChild,
    }

    impl Started {
        pub(super) fn id(&self) -> u32 {
            self.child.identity().pid
        }

        pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            Ok(self.child.try_wait()?.map(ExitStatus::from_raw))
        }
    }

    /// Starts `cmd` suspended in the run Job, writing to this launcher's own output as a payload
    /// a launcher replaces itself with does, and lets it run.
    pub(super) fn start(unit: &Unit, cmd: Command) -> io::Result<Started> {
        let program = std::path::PathBuf::from(cmd.get_program());
        let text = |part: &std::ffi::OsStr| {
            part.to_str()
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other("a payload argument is not text"))
        };
        let args = cmd.get_args().map(text).collect::<io::Result<Vec<_>>>()?;
        let env = cmd
            .get_envs()
            .filter_map(|(name, value)| Some((text(name).ok()?, text(value?).ok()?)))
            .collect::<Vec<_>>();
        let plan = fastgate_exec::isolation::job::Plan {
            program: &program,
            args: &args,
            env: &env,
            cwd: cmd.get_current_dir(),
            shares_output: true,
        };
        let held = Backend::host()
            .map_err(io::Error::other)?
            .spawn(unit, &plan)?;
        let running = held.release()?;
        Ok(Started {
            child: running.child,
        })
    }
}

#[cfg(target_os = "macos")]
mod os {
    use fastgate_exec::isolation::spec::{Level, UnitName, UnitSpec};
    use fastgate_exec::isolation::{Backend, Unit};
    use std::io;
    use std::process::{Command, ExitStatus};

    /// The payload's own process group inside the session, held by its unit until it is empty.
    pub(super) struct Started {
        group: Unit,
        pid: u32,
    }

    impl Started {
        pub(super) fn id(&self) -> u32 {
            self.pid
        }

        pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            self.group.try_wait()
        }
    }

    /// Starts `cmd` as the leader of a process group of its own inside the session.
    pub(super) fn start(unit: &Unit, mut cmd: Command) -> io::Result<Started> {
        let backend = Backend::host().map_err(io::Error::other)?;
        let spec = UnitSpec {
            name: UnitName {
                registration: String::new(),
                level: Level::Target(0),
            },
            memory: None,
            memory_soft: None,
            swap_off: false,
            cpu: None,
            io_accounting: false,
            deadline: std::time::Instant::now(),
        };
        let group = backend
            .create(Some(unit), &spec, &|_| Ok(()))
            .map_err(|fault| io::Error::other(fault.why().to_owned()))?;
        let held = backend.spawn(&group, &mut cmd)?;
        let pid = held.identity().pid;
        held.release()?;
        Ok(Started { group, pid })
    }
}
