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

use fastgate_base::own_program;
use fastgate_base::sync::lock;
use fastgate_exec::isolation::handle::{Census, Handle};
use fastgate_exec::isolation::spec::{Level, UnitName, UnitSpec};
use fastgate_exec::isolation::stop::StopStep;
use fastgate_exec::isolation::{Backend, Unit};
use std::ffi::OsString;
use std::io;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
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
    fastgate_base::started::count();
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

/// What `Foreground::answer` decided for a waiting launcher.
#[derive(Debug)]
pub(crate) enum ForegroundReply {
    #[allow(dead_code)]
    Waiting,
    #[allow(dead_code)]
    Denied,
    Granted(OwnerHold),
}

/// Starter-side handle kept for signature parity with Linux; macOS and Windows watch the
/// starter's kernel identity directly via `ExitWaiter`.
#[derive(Debug)]
pub(crate) struct OwnerHold;

#[derive(Debug, Clone, PartialEq, Eq)]
enum OwnerState {
    Live,
    Gone,
    Error(String),
}

/// Launcher-side event watch over the foreground starter (and optional private-queue test owner)
/// backed by `kqueue NOTE_EXIT` on macOS and `WaitForSingleObject` on Windows.
pub(crate) struct OwnerLife {
    state: Arc<Mutex<OwnerState>>,
}

/// What woke the supervisor while waiting on the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WaitEvent {
    ChildExited,
    OwnerGone,
    OwnerWatchError(String),
    Timeout,
}

/// Decides what one `ExitWaiter::wait` outcome means for the owner's state. An OS wait error must
/// never mark a live starter as gone; only a confirmed exit (`Ok(true)` or `Alive::No`) does.
fn classify_wait_outcome(
    result: io::Result<bool>,
    alive: impl FnOnce() -> fastgate_base::process::Alive,
) -> Option<OwnerState> {
    use fastgate_base::process::Alive;
    match result {
        Ok(true) => Some(OwnerState::Gone),
        Ok(false) => None,
        Err(e) => Some(match alive() {
            Alive::No => OwnerState::Gone,
            Alive::Yes => OwnerState::Error(format!("owner exit watch failed: {e}")),
            Alive::Unknown(why) => {
                OwnerState::Error(format!("owner exit watch failed: {e}; {why}"))
            }
        }),
    }
}

fn record_owner_state(slot: &Mutex<OwnerState>, next: OwnerState) {
    let mut state = lock(slot);
    if !matches!(*state, OwnerState::Gone) {
        *state = next;
    }
}

impl OwnerLife {
    /// Pins `(pid, birth)` and starts an event-driven exit watch. Returns `Ok(None)` only when
    /// the process is genuinely gone or its birth no longer matches; OS and thread-spawn errors
    /// are returned as `Err` so they are never mistaken for owner death.
    fn from_identity(pid: u32, birth: u64) -> io::Result<Option<Self>> {
        let Some(who) =
            fastgate_base::process::Identity::of(pid)?.filter(|who| who.birth.number() == birth)
        else {
            return Ok(None);
        };
        let state = Arc::new(Mutex::new(OwnerState::Live));
        Self::watch_identity(&state, who)?;
        Ok(Some(Self { state }))
    }

    fn watch_identity(
        state: &Arc<Mutex<OwnerState>>,
        who: fastgate_base::process::Identity,
    ) -> io::Result<()> {
        let waiter = fastgate_base::process::ExitWaiter::new(&who)?;
        let slot = Arc::clone(state);
        std::thread::Builder::new()
            .name("fastgate-owner-watch".into())
            .spawn(move || {
                // Block on kernel exit event with no polling; exits when the process ends or
                // when this launcher exits.
                loop {
                    let waited = waiter.wait(Instant::now() + Duration::from_secs(24 * 3600));
                    if let Some(next) = classify_wait_outcome(waited, || who.alive()) {
                        record_owner_state(&slot, next);
                        return;
                    }
                }
            })?;
        Ok(())
    }

    /// Attaches the test harness's owner process when running under a private test runtime.
    pub(crate) fn with_test_owner(owner: Option<Self>) -> Result<Option<Self>, String> {
        let Some((pid, birth)) = super::test_owner_from_env() else {
            return Ok(owner);
        };
        let who = fastgate_base::process::Identity::of(pid)
            .map_err(|e| format!("could not inspect test owner {pid}: {e}"))?
            .filter(|who| who.birth.number() == birth);
        let life = owner.unwrap_or_else(|| Self {
            state: Arc::new(Mutex::new(OwnerState::Live)),
        });
        match who {
            Some(who) => Self::watch_identity(&life.state, who)
                .map_err(|e| format!("could not watch test owner {pid}: {e}"))?,
            None => record_owner_state(&life.state, OwnerState::Gone),
        }
        Ok(Some(life))
    }

    fn state(&self) -> OwnerState {
        lock(&self.state).clone()
    }
}

pub(crate) fn wait_child_or_owner(
    pinned: &crate::machine::procs::Pinned,
    owner: Option<&OwnerLife>,
    wait: Duration,
) -> Result<WaitEvent, String> {
    if let Some(event) = owner_event(owner) {
        return Ok(event);
    }
    if crate::machine::procs::exited_within(pinned, wait)? {
        return Ok(WaitEvent::ChildExited);
    }
    Ok(owner_event(owner).unwrap_or(WaitEvent::Timeout))
}

fn owner_event(owner: Option<&OwnerLife>) -> Option<WaitEvent> {
    match owner?.state() {
        OwnerState::Live => None,
        OwnerState::Gone => Some(WaitEvent::OwnerGone),
        OwnerState::Error(why) => Some(WaitEvent::OwnerWatchError(why)),
    }
}

/// The starter's side of the foreground permission. Carries the starter's verified identity so
/// the launcher can watch for starter death via the OS kernel.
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
        let me = fastgate_base::process::Identity::this()?;
        Ok(Self {
            name: format!("fastgate-start-{}:{}-{nonce}", me.pid, me.birth.number()),
        })
    }

    /// No launcher asks over a socket here, so the decision counts as delivered immediately.
    pub(crate) fn answer(&self, launcher: u32) -> io::Result<ForegroundReply> {
        let _ = launcher;
        Ok(ForegroundReply::Granted(OwnerHold))
    }

    pub(crate) fn exited_within(
        &self,
        pinned: &crate::machine::procs::Pinned,
        wait: Duration,
    ) -> io::Result<bool> {
        crate::machine::procs::exited_within(pinned, wait).map_err(io::Error::other)
    }
}

/// The launcher's side of the foreground permission: binds an event-driven kernel exit watch to
/// the starter's identity.
pub(crate) fn foreground_permits(
    name: &str,
    deadline: Option<Instant>,
) -> io::Result<Option<OwnerLife>> {
    if deadline.is_some_and(|end| Instant::now() >= end) {
        return Err(timeout());
    }
    let identity = name
        .strip_prefix("fastgate-start-")
        .and_then(|rest| rest.split_once('-'))
        .and_then(|(id, _)| id.split_once(':'))
        .and_then(|(pid, birth)| Some((pid.parse().ok()?, birth.parse().ok()?)))
        .ok_or_else(|| io::Error::other("the foreground starter identity is invalid"))?;
    OwnerLife::from_identity(identity.0, identity.1)
}

/// The launcher's side of the payload gate: the run's unit, ready to take the payload. A launch
/// inside an enclosing run has none: its payload is a plain child, inside the enclosing run's
/// unit as every process it starts is.
pub(crate) struct Handoff {
    unit: Option<LeaseUnit>,
    low: bool,
}

impl Handoff {
    /// The gate of a payload, which gives way to the machine's other programs when it is `low`.
    pub(crate) fn prepare(
        receipt: &std::path::Path,
        unit: Option<LeaseUnit>,
        low: bool,
    ) -> io::Result<Self> {
        if let Some(unit) = &unit {
            os::keep_ledger(unit, receipt)?;
        }
        Ok(Self { unit, low })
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
            passes_a_stop_on: own_program::runs_as(cmd.get_program()),
            unit: self.unit.clone(),
            slot: Arc::new(Mutex::new(Slot::Waiting(Box::new(cmd)))),
        })
    }

    pub(crate) fn peer(self, payload: &Payload, deadline: Option<Instant>) -> io::Result<Pending> {
        let _ = deadline;
        Ok(Pending {
            unit: self.unit,
            low: self.low,
            slot: payload.slot.clone(),
        })
    }
}

/// A gate waiting for its authorization: the payload starts in the unit when it is given.
pub(crate) struct Pending {
    unit: Option<LeaseUnit>,
    low: bool,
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
        fastgate_base::started::count();
        *slot = Slot::Running(match &self.unit {
            Some(unit) => Run::InUnit(Box::new(os::start(unit, *cmd, self.low)?)),
            None => Run::Plain(cmd.spawn()?),
        });
        Ok(ExecProof)
    }
}

/// The proof that the payload was started in its unit.
pub(crate) struct ExecProof;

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

/// The run's payload: started in the run's unit once authorized.
pub(crate) struct Payload {
    passes_a_stop_on: bool,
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

    /// Whether the payload is another fastgate, which catches a request to end and asks what it
    /// started itself. No other system than Linux can ask a run to end so.
    pub(crate) fn passes_a_stop_on(&self) -> bool {
        cfg!(unix) && self.passes_a_stop_on
    }

    pub(crate) fn ended(&self) -> bool {
        match &mut *lock(&self.slot) {
            Slot::Running(run) => matches!(run.try_wait(), Ok(Some(_))),
            Slot::Waiting(_) | Slot::Stopped => false,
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

/// Asks the payload alone to end. It is not reaped while it runs, so its ID is its own.
#[cfg(unix)]
fn ask(child: &Payload) -> io::Result<()> {
    use rustix::process::{Pid, Signal, kill_process};
    let Slot::Running(run) = &mut *lock(&child.slot) else {
        return Ok(());
    };
    if run.try_wait()?.is_some() {
        return Ok(());
    }
    let pid = i32::try_from(run.id()).ok().and_then(Pid::from_raw);
    let pid = pid.ok_or_else(|| io::Error::other("the payload has no process ID"))?;
    Ok(kill_process(pid, Signal::TERM)?)
}

/// Stops the payload alone, and with a hard stop the whole of the run's unit. No request to end
/// reaches it on Windows, so the stop escalates there after its grace.
pub(crate) fn signal_child(child: &Payload, sig: crate::machine::procs::Signal) -> io::Result<()> {
    #[cfg(unix)]
    if sig == crate::machine::procs::Signal::TERM {
        return ask(child);
    }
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

/// The first ledger write failure on the run's unit (such as exceeding 1 MiB), if any.
pub(crate) fn ledger_trouble(payload: &Payload) -> Option<String> {
    payload.unit().and_then(Unit::ledger_trouble)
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

    pub(super) fn keep_ledger(_unit: &Unit, _receipt: &std::path::Path) -> io::Result<()> {
        Ok(())
    }

    /// Starts `cmd` suspended in the run Job, writing to this launcher's own output as a payload
    /// a launcher replaces itself with does, and lets it run.
    pub(super) fn start(unit: &Unit, cmd: Command, low: bool) -> io::Result<Started> {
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
            low,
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
    use fastgate_exec::isolation::spec::{Level, UnitSpec};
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

    /// Writes every member of the session into the launch's ledger before the payload starts,
    /// so a killed launcher still leaves every member named for a later sweep.
    pub(super) fn keep_ledger(unit: &Unit, receipt: &std::path::Path) -> io::Result<()> {
        let dir = crate::machine::witness::witness_dir(receipt);
        std::fs::create_dir_all(&dir)?;
        unit.keep_ledger(&crate::machine::witness::witness_file(receipt))
    }

    /// Starts `cmd` as the leader of a process group of its own inside the session.
    pub(super) fn start(unit: &Unit, mut cmd: Command, low: bool) -> io::Result<Started> {
        let backend = Backend::host().map_err(io::Error::other)?;
        let spec = UnitSpec::nested(String::new(), Level::Target(0), std::time::Instant::now());
        let group = backend
            .create(Some(unit), &spec, &|_| Ok(()))
            .map_err(|fault| io::Error::other(fault.why().to_owned()))?;
        let held = backend.spawn(&group, &mut cmd)?;
        let pid = held.identity().pid;
        if low {
            crate::machine::procs::give_way(Some(pid));
        }
        held.release()?;
        Ok(Started { group, pid })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::process::Alive;

    #[test]
    fn wait_error_never_marks_a_live_owner_as_gone() {
        let err = || Err(io::Error::from_raw_os_error(1));
        assert!(matches!(
            classify_wait_outcome(err(), || Alive::Yes),
            Some(OwnerState::Error(_))
        ));
        assert!(matches!(
            classify_wait_outcome(err(), || Alive::Unknown("unread".into())),
            Some(OwnerState::Error(_))
        ));
        assert_eq!(
            classify_wait_outcome(err(), || Alive::No),
            Some(OwnerState::Gone)
        );
        assert_eq!(
            classify_wait_outcome(Ok(true), || Alive::Yes),
            Some(OwnerState::Gone)
        );
        assert_eq!(classify_wait_outcome(Ok(false), || Alive::Yes), None);
    }
}
