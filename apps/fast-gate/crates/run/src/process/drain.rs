//! Waiting for one child: its output read as bytes, line by line, on two threads, and its exit on a
//! third, all into one channel, so a single loop holds every deadline. Past the cap, or when the
//! child has exited but something it left behind still holds its output open past the grace, the
//! loop kills the tree and keeps draining. A line that is not UTF-8 is shown lossily and never
//! stops the reading, so the child never meets a closed pipe.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// How long a killed tree may take to close its output before the wait gives up on it.
const AFTER_KILL: Duration = Duration::from_secs(5);

enum Msg {
    Out(String),
    Err(String),
    Closed,
    Exited(std::io::Result<ExitStatus>),
}

/// What the wait saw.
pub struct Drained {
    pub status: Option<ExitStatus>,
    /// Killed at the cap, before the child exited.
    pub capped: bool,
    /// Killed after the child exited, because its leftovers held its output open.
    pub leftovers: bool,
    /// The tree was killed but never let go of its output, so the wait stopped watching it.
    pub abandoned: bool,
}

/// The deadlines one wait keeps.
pub struct Limits {
    pub cap: Option<Duration>,
    /// How long output may stay open after the child exits.
    pub grace: Duration,
}

/// Waits for `child`, giving each stdout line to `out` and each stderr line to `err`, and calling
/// `kill` once when a deadline passes.
pub fn wait(
    mut child: Child,
    limits: &Limits,
    out: &mut dyn FnMut(&str),
    err: &mut dyn FnMut(&str),
    kill: &mut dyn FnMut(),
) -> Drained {
    let started = Instant::now();
    let (tx, rx) = mpsc::channel();
    let mut open = 0;
    if let Some(o) = child.stdout.take() {
        read_lines(o, tx.clone(), Msg::Out);
        open += 1;
    }
    if let Some(e) = child.stderr.take() {
        read_lines(e, tx.clone(), Msg::Err);
        open += 1;
    }
    std::thread::spawn(move || {
        let _ = tx.send(Msg::Exited(child.wait()));
    });
    let mut loop_ = Loop {
        rx,
        open,
        exited: None,
        deadline: limits.cap.map(|c| started + c),
        killed_at: None,
        d: Drained {
            status: None,
            capped: false,
            leftovers: false,
            abandoned: false,
        },
    };
    loop_.run(limits.grace, out, err, kill);
    loop_.d
}

struct Loop {
    rx: Receiver<Msg>,
    open: usize,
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
            // pause never lets the channel wait out its timeout.
            if self.deadline.is_some_and(|at| Instant::now() >= at) {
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
                Ok(Msg::Exited(status)) => self.exited(status, grace),
                Err(RecvTimeoutError::Timeout) if self.killed_at.is_some() => {
                    self.d.abandoned = true;
                    return;
                }
                Err(RecvTimeoutError::Timeout) => self.deadline_passed(kill),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

impl Loop {
    fn exited(&mut self, status: std::io::Result<ExitStatus>, grace: Duration) {
        self.d.status = status.ok();
        self.exited = Some(Instant::now());
        // From now on only the grace is left, unless a kill already set its own wait.
        if self.killed_at.is_none() {
            self.deadline = Some(Instant::now() + grace);
        }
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
        self.killed_at = Some(Instant::now());
        self.deadline = Some(Instant::now() + AFTER_KILL);
    }
}

fn read_lines(stream: impl Read + Send + 'static, tx: Sender<Msg>, wrap: fn(String) -> Msg) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    while buf.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                        buf.pop();
                    }
                    let _ = tx.send(wrap(String::from_utf8_lossy(&buf).into_owned()));
                }
            }
        }
        let _ = tx.send(Msg::Closed);
    });
}
