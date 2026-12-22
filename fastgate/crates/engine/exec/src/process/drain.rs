//! Waiting for one child: its output read as bytes, line by line, on two threads, and its exit on a
//! third, so a single loop holds every deadline. The exit is kept, with the moment it happened,
//! apart from the output, so a child that exited in time is never taken for one that ran past its
//! cap because its last lines were still queued. Past the cap, or when the child has exited but
//! something it left behind still holds its output open past the grace, the loop kills the tree
//! and keeps draining. A line that is not UTF-8 is shown lossily and never stops the reading, so
//! the child never meets a closed pipe.
//!
//! The exit is seen without reaping the child, so its process ID, which is its group's, stays its
//! own until the launcher reaps it after its whole tree retired. The drain knows only the
//! producer's leader and streams, so every backend's producer drains the same way.

mod reader;
use super::capture::ByteBudget;
use crate::producer::{Ending, Exited, Leader, Producer, Stream};
use fastgate_base::sync::lock;
use reader::{Reading, reader};
use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a killed tree may take to close its output before the wait gives up on it.
const AFTER_KILL: Duration = Duration::from_secs(5);

/// The longest a deadline may lie ahead: one day past any cap, so adding a cap to any later
/// moment of the wait cannot overflow the clock.
const MARGIN: Duration = Duration::from_secs(86_400);

enum Msg {
    Out(String),
    Err(String),
    Captured(usize, Vec<u8>),
    CaptureFailed(String),
    Closed,
    /// A stream could not be read, so the output is not whole.
    Unread(String),
    /// The child exited; what it gave is in the exit slot.
    Exited,
}

struct Exit {
    status: Result<Ending, String>,
    at: Instant,
    leader: Leader,
}

type Slot = Arc<Mutex<Option<Exit>>>;

/// The different reasons the drain can initiate a kill.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum Termination {
    #[default]
    Natural,
    StartupCap,
    WorkloadCap,
    PipeGrace,
    Stopped,
}

/// What an observer saw of a producer's workload while its output drains.
pub enum Observation {
    /// Only a start that places its producer after it runs has a workload not yet seen.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Starting,
    Running,
    /// Nothing to act on yet: the deadline stands, and the observer is asked again soon.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Waiting,
    Stop,
}

/// A monitor failed to start. The kill was requested, and the caller still owns the child.
#[derive(Debug)]
pub struct MonitorFailed {
    pub why: String,
    pub child: Exited,
}

/// What the wait saw after monitoring started.
#[derive(Debug, Default)]
pub struct Drained {
    pub(super) captured: [Option<Vec<u8>>; 2],
    /// The exit code; `None` when a signal ended the child or its exit was not seen.
    pub exit: Option<i32>,
    /// The number of the signal that ended the child.
    pub signal: Option<i32>,
    pub wall: Option<Duration>,
    pub termination: Termination,
    /// The hard kill ran (at a cap, pipe grace, or after a polite stop grace expired).
    pub force_killed: bool,
    /// Outer backstop deadline of a polite stop, when one began.
    pub stop_deadline: Option<Instant>,
    /// The tree was killed but never let go of its output, so the wait stopped watching it.
    pub abandoned: bool,
    /// Why the child's exit could not be seen, when it could not.
    pub unseen: Option<String>,
    /// Why some of its output could not be read, when it could not.
    pub unread: Option<String>,
    /// The exited child, not yet reaped.
    pub child: Option<Exited>,
}

impl Drained {
    /// Returns both captured streams. The caller must also check for a read or exit fault.
    pub fn take_captured(&mut self) -> [Vec<u8>; 2] {
        std::mem::take(&mut self.captured).map(Option::unwrap_or_default)
    }
}

/// The deadlines one wait keeps.
pub struct Limits {
    pub cap: Option<Duration>,
    /// How long output may stay open after the child exits.
    pub grace: Duration,
}

impl Limits {
    /// Whether every deadline of a wait that starts now can be kept on this clock, checked before
    /// the child starts, so a limit too long to add is refused instead of dropped.
    pub fn check(&self) -> Result<(), String> {
        self.check_with_stop(Duration::ZERO)
    }

    /// As [`Limits::check`], also checking that a polite stop grace fits before the hard-kill wait.
    pub fn check_with_stop(&self, stop_grace: Duration) -> Result<(), String> {
        self.cap
            .unwrap_or_default()
            .max(self.grace)
            .max(stop_grace)
            .checked_add(AFTER_KILL + MARGIN)
            .and_then(|longest| Instant::now().checked_add(longest))
            .map(|_| ())
            .ok_or_else(|| format!("the time limit {:?} is too long to keep", self.cap))
    }
}

/// A polite stop sent on [`Observation::Stop`] before escalating to the hard kill.
/// `ask` returns `false` when the host has no polite stop, so the hard kill runs at once.
pub struct Polite<'a> {
    pub grace: Duration,
    pub ask: &'a mut dyn FnMut() -> bool,
}

/// Waits for `child`, giving each stdout line to `out` and each stderr line to `err` with
/// its original ending, and calling `kill` once when a deadline passes.
/// The limits must have passed [`Limits::check`].
pub fn wait(
    child: Producer,
    limits: &Limits,
    started: Instant,
    out: &mut dyn FnMut(&str),
    err: &mut dyn FnMut(&str),
    kill: &mut dyn FnMut() -> bool,
) -> Result<Drained, MonitorFailed> {
    wait_with(child, limits, started, out, err, kill, &mut spawn)
}

/// Drain lines while a sibling can ask for the workload to stop.
pub fn wait_observed(
    child: Producer,
    limits: &Limits,
    started: Instant,
    out: &mut dyn FnMut(&str),
    err: &mut dyn FnMut(&str),
    kill: &mut dyn FnMut() -> bool,
    observe: Option<&mut dyn FnMut() -> Observation>,
) -> Result<Drained, MonitorFailed> {
    monitor(
        child, limits, started, out, err, kill, None, &mut spawn, None, observe,
    )
}

/// Sees each piece of a bounded stream the moment it is read, so a caller can time what a tool
/// printed, or act on its records, while it still runs.
pub type Watch = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// The shared byte allowance of a bounded wait, and who sees each stream as it arrives.
pub struct Bounded {
    pub budget: ByteBudget,
    pub out: Option<Watch>,
    pub err: Option<Watch>,
}

impl From<ByteBudget> for Bounded {
    fn from(budget: ByteBudget) -> Self {
        Self {
            budget,
            out: None,
            err: None,
        }
    }
}

/// Waits for a child with a shared byte allowance for both output streams. The captured bytes are
/// whole and in order, whoever watches them. `observe` is asked what the workload does meanwhile.
pub fn capture(
    child: Producer,
    limits: &Limits,
    started: Instant,
    output: impl Into<Bounded>,
    kill: &mut dyn FnMut() -> bool,
    observe: Option<&mut dyn FnMut() -> Observation>,
) -> Result<Drained, MonitorFailed> {
    capture_stoppable(child, limits, started, output, kill, None, observe)
}

/// As [`capture`], sending `polite` on [`Observation::Stop`] and waiting up to its grace for the
/// child's exit event before escalating to `kill`.
pub fn capture_stoppable(
    child: Producer,
    limits: &Limits,
    started: Instant,
    output: impl Into<Bounded>,
    kill: &mut dyn FnMut() -> bool,
    polite: Option<Polite<'_>>,
    observe: Option<&mut dyn FnMut() -> Observation>,
) -> Result<Drained, MonitorFailed> {
    monitor(
        child,
        limits,
        started,
        &mut |_| {},
        &mut |_| {},
        kill,
        polite,
        &mut spawn,
        Some(output.into()),
        observe,
    )
}

fn spawn(name: &str, run: Box<dyn FnOnce() + Send>) -> io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)?;
    Ok(())
}

type Spawner<'a> = dyn FnMut(&str, Box<dyn FnOnce() + Send>) -> io::Result<()> + 'a;

fn wait_with(
    child: Producer,
    limits: &Limits,
    started: Instant,
    out: &mut dyn FnMut(&str),
    err: &mut dyn FnMut(&str),
    kill: &mut dyn FnMut() -> bool,
    spawn: &mut Spawner<'_>,
) -> Result<Drained, MonitorFailed> {
    monitor(
        child, limits, started, out, err, kill, None, spawn, None, None,
    )
}

#[allow(clippy::too_many_arguments)]
fn monitor(
    child: Producer,
    limits: &Limits,
    started: Instant,
    out: &mut dyn FnMut(&str),
    err: &mut dyn FnMut(&str),
    kill: &mut dyn FnMut() -> bool,
    polite: Option<Polite<'_>>,
    spawn: &mut Spawner<'_>,
    bytes: Option<Bounded>,
    observe: Option<&mut dyn FnMut() -> Observation>,
) -> Result<Drained, MonitorFailed> {
    let (tx, rx) = mpsc::channel();
    let Producer {
        leader,
        out: stdout,
        err: stderr,
        placing,
    } = child;
    let started = later(started, placing);
    let open = usize::from(stdout.is_some()) + usize::from(stderr.is_some());
    let pipes = Arc::new(Mutex::new(Pipes::open(open)));
    if let Err(why) = readers([stdout, stderr], &tx, &pipes, spawn, bytes) {
        return Err(setup_failed(why, leader, kill));
    }
    let slot: Slot = Arc::new(Mutex::new(None));
    if let Err((error, child)) = watch_exit(leader, Arc::clone(&slot), tx, spawn) {
        return Err(setup_failed(
            format!("the exit watcher could not start: {error}"),
            child,
            kill,
        ));
    }
    let mut loop_ = Loop {
        rx,
        slot,
        open,
        pipes,
        started,
        exited: None,
        deadline: limits.cap.map(|c| later(started, c)),
        stopping_at: None,
        stop_deadline: None,
        killed_at: None,
        d: Drained::default(),
    };
    loop_.run(limits.grace, out, err, kill, polite, Instant::now, observe);
    loop_.d.force_killed = loop_.killed_at.is_some();
    loop_.d.stop_deadline = loop_.stop_deadline;
    // An exit that came after the wait stopped watching still hands back its child, so the
    // launcher reaps it with the rest.
    if loop_.d.child.is_none() {
        let mut slot = lock(&loop_.slot);
        loop_.d.child = slot.take().map(|e| Exited(e.leader));
    }
    Ok(loop_.d)
}

fn readers(
    [stdout, stderr]: [Option<Stream>; 2],
    tx: &Sender<Msg>,
    pipes: &Arc<Mutex<Pipes>>,
    spawn: &mut Spawner<'_>,
    bytes: Option<Bounded>,
) -> Result<(), String> {
    let mode = |index, wrap| match &bytes {
        Some(bytes) => Reading::Bytes {
            index,
            budget: bytes.budget.clone(),
            watch: if index == 1 {
                bytes.err.clone()
            } else {
                bytes.out.clone()
            },
        },
        None => Reading::Lines(wrap),
    };
    if let Some(stdout) = stdout {
        reader(
            stdout,
            tx.clone(),
            mode(0, Msg::Out),
            Arc::clone(pipes),
            spawn,
            "stdout",
        )
        .map_err(|e| format!("the stdout reader could not start: {e}"))?;
    }
    if let Some(stderr) = stderr {
        reader(
            stderr,
            tx.clone(),
            mode(1, Msg::Err),
            Arc::clone(pipes),
            spawn,
            "stderr",
        )
        .map_err(|e| format!("the stderr reader could not start: {e}"))?;
    }
    Ok(())
}

fn setup_failed(why: String, leader: Leader, kill: &mut dyn FnMut() -> bool) -> MonitorFailed {
    kill();
    MonitorFailed {
        why,
        child: Exited(leader),
    }
}

#[derive(Debug)]
struct Pipes {
    open: usize,
    latest_close: Option<Instant>,
}

impl Pipes {
    fn open(count: usize) -> Self {
        Self {
            open: count,
            latest_close: None,
        }
    }

    fn close(&mut self, at: Instant) {
        self.open -= 1;
        self.latest_close = Some(self.latest_close.map_or(at, |previous| previous.max(at)));
    }

    fn closed_by(&self, deadline: Instant) -> bool {
        self.open == 0 && self.latest_close.is_none_or(|at| at <= deadline)
    }
}

/// `at + by`, which [`Limits::check`] has shown fits; the moment itself if it ever did not, so a
/// deadline is kept early rather than never.
pub(crate) fn later(at: Instant, by: Duration) -> Instant {
    at.checked_add(by).unwrap_or(at)
}

/// Sees the child exit on a thread of its own, without reaping it, and keeps how and when.
fn watch_exit(
    child: Leader,
    slot: Slot,
    tx: Sender<Msg>,
    spawn: &mut Spawner<'_>,
) -> Result<(), (io::Error, Leader)> {
    let owned = Arc::new(Mutex::new(Some(child)));
    let working = Arc::clone(&owned);
    spawn(
        "waitpid",
        Box::new(move || {
            let child = lock(&working).take().expect("registered child");
            watch(child, slot, tx);
        }),
    )
    .map_err(|err| (err, lock(&owned).take().expect("unmonitored child")))
}

fn watch(leader: Leader, slot: Slot, tx: Sender<Msg>) {
    let status = leader.wait_ended();
    let exit = Exit {
        status,
        at: Instant::now(),
        leader,
    };
    *lock(&slot) = Some(exit);
    if tx.send(Msg::Exited).is_err() {
        // Nobody waits any more: the child is reaped here, so it never lingers.
        let taken = lock(&slot).take();
        if let Some(e) = taken
            && let Err(why) = crate::producer::reap(Exited(e.leader))
        {
            eprintln!("fastgate: {why}");
        }
    }
}

struct Loop {
    rx: Receiver<Msg>,
    slot: Slot,
    open: usize,
    pipes: Arc<Mutex<Pipes>>,
    started: Instant,
    exited: Option<Instant>,
    deadline: Option<Instant>,
    stopping_at: Option<Instant>,
    stop_deadline: Option<Instant>,
    killed_at: Option<Instant>,
    d: Drained,
}

impl Loop {
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        grace: Duration,
        out: &mut dyn FnMut(&str),
        err: &mut dyn FnMut(&str),
        kill: &mut dyn FnMut() -> bool,
        mut polite: Option<Polite<'_>>,
        now: impl Fn() -> Instant,
        mut observe: Option<&mut dyn FnMut() -> Observation>,
    ) {
        loop {
            // A deadline is checked before each message, because a child that prints without a
            // pause never lets the channel wait out its timeout; and the exit is looked for first,
            // because it may have come in time behind queued output.
            if let Some(at) = self.deadline
                && now() >= at
            {
                if self.exited.is_none() && self.take_exit(grace, Some(at)) {
                    continue;
                }
                if self.exited.is_some() && lock(&self.pipes).closed_by(at) {
                    self.deadline = None;
                    continue; // The pipes are closed; only buffered output remains.
                }
                if self.killed_at.is_some() {
                    self.d.abandoned = true;
                    return;
                }
                self.deadline_passed(kill, &now);
                continue;
            }
            if self.exited.is_some() && self.open == 0 {
                return;
            }
            let mut wake = self.deadline;
            if self.exited.is_none()
                && self.stopping_at.is_none()
                && self.killed_at.is_none()
                && let Some(observe) = observe.as_deref_mut()
            {
                match observe() {
                    Observation::Starting | Observation::Waiting => {}
                    Observation::Running => self.deadline = None,
                    Observation::Stop => {
                        self.stop_requested(grace, kill, polite.as_mut(), &now);
                        continue;
                    }
                }
                let poll_at = now() + Duration::from_millis(20);
                wake = Some(
                    self.deadline
                        .map_or(poll_at, |deadline| deadline.min(poll_at)),
                );
            }
            let msg = match wake {
                Some(at) => self.rx.recv_timeout(at.saturating_duration_since(now())),
                None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match msg {
                Ok(Msg::Out(line)) => out(&line),
                Ok(Msg::Err(line)) => err(&line),
                Ok(Msg::Captured(index, bytes)) => self.d.captured[index] = Some(bytes),
                Ok(Msg::CaptureFailed(why)) => {
                    self.d.unread.get_or_insert(why);
                    if self.killed_at.is_none() {
                        self.deadline_passed(kill, &now);
                    }
                }
                Ok(Msg::Closed) => self.open -= 1,
                Ok(Msg::Unread(why)) => {
                    self.d.unread.get_or_insert(why);
                }
                Ok(Msg::Exited) => {
                    let initial_deadline = self
                        .deadline
                        .filter(|_| self.killed_at.is_none() && self.exited.is_none());
                    self.take_exit(grace, initial_deadline);
                }
                // The deadline is acted on at the top of the loop.
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Takes the child's exit from its slot, when it is there and, with `by`, came no later than
    /// that deadline. From the exit on, only the grace is left, counted from the exit itself,
    /// unless a kill already set its own wait.
    fn take_exit(&mut self, grace: Duration, by: Option<Instant>) -> bool {
        let mut slot = lock(&self.slot);
        if slot.as_ref().is_none_or(|e| by.is_some_and(|by| e.at > by)) {
            return false;
        }
        let Some(exit) = slot.take() else {
            return false;
        };
        match exit.status {
            Ok(Ending::Exited(code)) => self.d.exit = Some(code),
            Ok(Ending::Signaled(signal)) => self.d.signal = Some(signal),
            Err(why) => self.d.unseen = Some(why),
        }
        self.d.child = Some(Exited(exit.leader));
        self.exited = Some(exit.at);
        self.d.wall = Some(exit.at.saturating_duration_since(self.started));
        if self.killed_at.is_none() {
            let pipe_end = later(exit.at, grace);
            self.deadline = Some(match self.stop_deadline {
                Some(stop_end) => stop_end.min(pipe_end),
                None => pipe_end,
            });
        }
        true
    }

    /// Starts a polite stop when available, waiting on the child's exit event up to its grace, or
    /// escalates straight to the hard kill when the host has no polite stop or zero grace.
    fn stop_requested(
        &mut self,
        grace: Duration,
        kill: &mut dyn FnMut() -> bool,
        polite: Option<&mut Polite<'_>>,
        now: impl Fn() -> Instant,
    ) {
        if self.take_exit(grace, None) {
            return;
        }
        self.d.termination = Termination::Stopped;
        if let Some(polite) = polite
            && !polite.grace.is_zero()
            && (polite.ask)()
        {
            let at = now();
            let stop_end = later(at, polite.grace);
            self.stopping_at = Some(at);
            self.stop_deadline = Some(stop_end);
            self.deadline = Some(stop_end);
            return;
        }
        kill();
        self.wait_after_kill(now());
    }

    /// The cap, polite stop grace, or pipe grace after the exit passed: the tree is killed, and
    /// the loop waits a last while for its output to close.
    fn deadline_passed(&mut self, kill: &mut dyn FnMut() -> bool, now: impl FnOnce() -> Instant) {
        let workload_exec = kill();
        if self.d.termination != Termination::Stopped {
            self.d.termination = match (self.exited, workload_exec) {
                (Some(_), _) => Termination::PipeGrace,
                (None, true) => Termination::WorkloadCap,
                (None, false) => Termination::StartupCap,
            };
        }
        self.wait_after_kill(now());
    }

    fn wait_after_kill(&mut self, now: Instant) {
        self.killed_at = Some(now);
        self.deadline = Some(later(now, AFTER_KILL));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
