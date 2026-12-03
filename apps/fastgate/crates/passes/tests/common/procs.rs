//! Child processes: this test binary run again with one role. Each child's output is read line by
//! line on its own thread, so every wait for a line has a deadline, and the guard kills and reaps
//! every child it holds when it is dropped, also when a test fails.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

pub const ROLE: &str = "FG_PASSES_TEST_ROLE";
pub const ROOT: &str = "FG_PASSES_TEST_ROOT";
pub const ARG: &str = "FG_PASSES_TEST_ARG";
/// The file whose appearance releases every child waiting at the barrier.
pub const GO: &str = "go";
pub const DEADLINE: Duration = Duration::from_secs(60);

pub struct Proc {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
}

/// The command that runs this test binary as one child in `role`.
pub fn command(root: &Path, role: &str, arg: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("this test binary"));
    command
        .args(["--exact", "child_process", "--ignored", "--nocapture"])
        .args(["--test-threads=1"])
        .env(ROLE, role)
        .env(ROOT, root)
        .env(ARG, arg);
    command
}

/// Starts a child in `role` on the store at `root`.
pub fn spawn(root: &Path, role: &str, arg: &str) -> Proc {
    start(command(root, role, arg))
}

/// Starts `command`, reading its output.
pub fn start(mut command: Command) -> Proc {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn a child");
    let out = child.stdout.take().expect("stdout");
    let (tx, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    Proc {
        child,
        lines,
        seen: Vec::new(),
    }
}

impl Proc {
    /// Waits for a line holding `mark`, and returns what follows it on the line.
    pub fn wait_line(&mut self, mark: &str) -> String {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    self.seen.push(line.clone());
                    if let Some(at) = line.find(mark) {
                        return line[at + mark.len()..].trim().to_owned();
                    }
                }
                Err(RecvTimeoutError::Timeout) => panic!("no {mark} line in time: {:?}", self.seen),
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("the child ended before a {mark} line: {:?}", self.seen)
                }
            }
        }
    }

    /// Waits for the child to exit, until the deadline.
    pub fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status;
            }
            assert!(Instant::now() < deadline, "the child did not exit in time");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Waits for the child and requires that it succeeded.
    pub fn succeed(&mut self) {
        let status = self.wait();
        assert!(
            status.success(),
            "the child failed: {status}; {:?}",
            self.seen
        );
    }

    /// Kills the child and reaps it.
    pub fn kill(&mut self) {
        self.child.kill().expect("kill");
        self.wait();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Waits until every child is at the barrier, then lets them all go at once.
pub fn release(children: &mut [Proc], root: &Path) {
    for child in children.iter_mut() {
        child.wait_line("waiting");
    }
    std::fs::write(root.join(GO), "").expect("go");
}

/// In a child: says it is at the barrier and waits until the parent lets it go.
pub fn barrier(root: &Path) {
    println!("waiting");
    wait_for(&root.join(GO));
}

/// In a child: waits until `path` exists.
pub fn wait_for(path: &Path) {
    let deadline = Instant::now() + DEADLINE;
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
