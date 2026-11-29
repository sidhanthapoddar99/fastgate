//! Waiting for one child: its output read as bytes, line by line, on two threads, and its exit on a
//! third, so a single loop holds every deadline. The exit is kept, with the moment it happened,
//! apart from the output, so a child that exited in time is never taken for one that ran past its
//! cap because its last lines were still queued. Past the cap, or when the child has exited but
//! something it left behind still holds its output open past the grace, the loop kills the tree
//! and keeps draining. A line that is not UTF-8 is shown lossily and never stops the reading, so
//! the child never meets a closed pipe.
//!
//! The exit is seen without reaping the child, so its process ID, which is its group's, stays its
//! own until the launcher reaps it after its whole tree retired.

use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
use nix::unistd::Pid;
use std::io::{BufRead, BufReader, Read};
use std::process::Child;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    Closed,
    /// A stream could not be read, so the output is not whole.
    Unread(String),
    /// The child exited; what it gave is in the exit slot.
    Exited,
}

/// How the child ended, when it was seen: its exit code, or `None` for a signal.
struct Exit {
    code: Result<Option<i32>, String>,
    at: Instant,
    child: Child,
}

type Slot = Arc<Mutex<Option<Exit>>>;

/// What the wait saw.
pub struct Drained {
    /// The exit code; `None` when a signal ended the child or its exit was not seen.
    pub exit: Option<i32>,
    pub wall: Option<Duration>,
    /// Killed at the cap, before the child exited.
    pub capped: bool,
    /// Killed after the child exited, because its leftovers held its output open.
    pub leftovers: bool,
    /// The tree was killed but never let go of its output, so the wait stopped watching it.
    pub abandoned: bool,
    /// Why the child's exit could not be seen, when it could not.
    pub unseen: Option<String>,
    /// Why some of its output could not be read, when it could not.
    pub unread: Option<String>,
    /// The exited child, not yet reaped.
    pub child: Option<Child>,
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
        self.cap
            .unwrap_or_default()
            .max(self.grace)
            .checked_add(AFTER_KILL + MARGIN)
            .and_then(|longest| Instant::now().checked_add(longest))
            .map(|_| ())
            .ok_or_else(|| format!("the time limit {:?} is too long to keep", self.cap))
    }
}

/// Waits for `child`, giving each stdout line to `out` and each stderr line to `err`, and calling
/// `kill` once when a deadline passes. The limits must have passed [`Limits::check`].
pub fn wait(
    mut child: Child,
    limits: &Limits,
    started: Instant,
    out: &mut dyn FnMut(&str),
    err: &mut dyn FnMut(&str),
    kill: &mut dyn FnMut(),
) -> Drained {
    let (tx, rx) = mpsc::channel();
    let mut open = 0;
    let physical_open = Arc::new(AtomicUsize::new(
        usize::from(child.stdout.is_some()) + usize::from(child.stderr.is_some()),
    ));
    if let Some(o) = child.stdout.take() {
        read_lines(o, tx.clone(), Msg::Out, Arc::clone(&physical_open));
        open += 1;
    }
    if let Some(e) = child.stderr.take() {
        read_lines(e, tx.clone(), Msg::Err, Arc::clone(&physical_open));
        open += 1;
    }
    let slot: Slot = Arc::new(Mutex::new(None));
    watch_exit(child, Arc::clone(&slot), tx);
    let mut loop_ = Loop {
        rx,
        slot,
        open,
        physical_open,
        started,
        exited: None,
        deadline: limits.cap.map(|c| later(started, c)),
        killed_at: None,
        d: Drained {
            exit: None,
            wall: None,
            capped: false,
            leftovers: false,
            abandoned: false,
            unseen: None,
            unread: None,
            child: None,
        },
    };
    loop_.run(limits.grace, out, err, kill);
    // An exit that came after the wait stopped watching still hands back its child, so the
    // launcher reaps it with the rest.
    if loop_.d.child.is_none() {
        let mut slot = loop_
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop_.d.child = slot.take().map(|e| e.child);
    }
    loop_.d
}

/// `at + by`, which [`Limits::check`] has shown fits; the moment itself if it ever did not, so a
/// deadline is kept early rather than never.
fn later(at: Instant, by: Duration) -> Instant {
    at.checked_add(by).unwrap_or(at)
}

/// Sees the child exit on a thread of its own, without reaping it, and keeps how and when.
fn watch_exit(child: Child, slot: Slot, tx: Sender<Msg>) {
    std::thread::spawn(move || {
        let pid = Pid::from_raw(child.id() as i32);
        let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT;
        let code = loop {
            match waitid(Id::Pid(pid), flags) {
                Ok(WaitStatus::Exited(_, c)) => break Ok(Some(c)),
                Ok(WaitStatus::Signaled(..)) => break Ok(None),
                Ok(_) | Err(nix::errno::Errno::EINTR) => {}
                Err(e) => break Err(format!("the child's exit could not be seen: {e}")),
            }
        };
        let exit = Exit {
            code,
            at: Instant::now(),
            child,
        };
        match slot.lock() {
            Ok(mut s) => *s = Some(exit),
            Err(poisoned) => *poisoned.into_inner() = Some(exit),
        }
        if tx.send(Msg::Exited).is_err() {
            // Nobody waits any more: the child is reaped here, so it never lingers.
            let taken = match slot.lock() {
                Ok(mut s) => s.take(),
                Err(poisoned) => poisoned.into_inner().take(),
            };
            if let Some(e) = taken {
                if let Err(why) = super::owned::reap(e.child) {
                    eprintln!("fast-gate: {why}");
                }
            }
        }
    });
}

struct Loop {
    rx: Receiver<Msg>,
    slot: Slot,
    open: usize,
    physical_open: Arc<AtomicUsize>,
    started: Instant,
    exited: Option<Instant>,
    deadline: Option<Instant>,
    killed_at: Option<Instant>,
    d: Drained,
}

impl Loop {
    fn run(
        &mut self,
        grace: Duration,
        out: &mut dyn FnMut(&str),
        err: &mut dyn FnMut(&str),
        kill: &mut dyn FnMut(),
    ) {
        while self.exited.is_none() || self.open > 0 {
            // A deadline is checked before each message, because a child that prints without a
            // pause never lets the channel wait out its timeout; and the exit is looked for first,
            // because it may have come in time behind queued output.
            if let Some(at) = self.deadline
                && Instant::now() >= at
            {
                if self.exited.is_none() && self.take_exit(grace, Some(at)) {
                    continue;
                }
                if self.exited.is_some() && self.physical_open.load(Ordering::Acquire) == 0 {
                    self.deadline = None;
                    continue; // The pipes are closed; only buffered output remains.
                }
                if self.killed_at.is_some() {
                    self.d.abandoned = true;
                    return;
                }
                self.deadline_passed(kill);
                continue;
            }
            let msg = match self.deadline {
                Some(at) => self
                    .rx
                    .recv_timeout(at.saturating_duration_since(Instant::now())),
                None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match msg {
                Ok(Msg::Out(line)) => out(&line),
                Ok(Msg::Err(line)) => err(&line),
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
        let mut slot = match self.slot.lock() {
            Ok(s) => s,
            Err(poisoned) => poisoned.into_inner(),
        };
        if slot.as_ref().is_none_or(|e| by.is_some_and(|by| e.at > by)) {
            return false;
        }
        let Some(exit) = slot.take() else {
            return false;
        };
        match exit.code {
            Ok(code) => self.d.exit = code,
            Err(why) => self.d.unseen = Some(why),
        }
        self.d.child = Some(exit.child);
        self.exited = Some(exit.at);
        self.d.wall = Some(exit.at.saturating_duration_since(self.started));
        if self.killed_at.is_none() {
            self.deadline = Some(later(exit.at, grace));
        }
        true
    }

    /// The cap, or the grace after the exit, passed: the tree is killed, and the loop waits a
    /// last while for its output to close.
    fn deadline_passed(&mut self, kill: &mut dyn FnMut()) {
        if self.exited.is_some() {
            self.d.leftovers = true;
        } else {
            self.d.capped = true;
        }
        kill();
        let now = Instant::now();
        self.killed_at = Some(now);
        self.deadline = Some(later(now, AFTER_KILL));
    }
}

fn read_lines(
    stream: impl Read + Send + 'static,
    tx: Sender<Msg>,
    wrap: fn(String) -> Msg,
    physical_open: Arc<AtomicUsize>,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Err(e) => {
                    let _ = tx.send(Msg::Unread(format!(
                        "the child's output could not be read: {e}"
                    )));
                    break;
                }
                Ok(_) => {
                    while buf.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                        buf.pop();
                    }
                    let _ = tx.send(wrap(String::from_utf8_lossy(&buf).into_owned()));
                }
            }
        }
        physical_open.fetch_sub(1, Ordering::AcqRel);
        let _ = tx.send(Msg::Closed);
    });
}

#[cfg(test)]
mod tests;
