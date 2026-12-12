//! Child processes: this test binary run again with one role. Each child's stdout is read line by
//! line on its own thread, so every wait for a line has a deadline. The [`Guard`] kills and reaps
//! every child it holds when it is dropped, also when a test fails.

use super::{GO, ID, ROLE, ROOT};
use std::io::{BufRead, BufReader};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// One child and the lines it printed.
pub(crate) struct Proc {
    pub id: u32,
    child: Child,
    lines: Receiver<String>,
    /// The last line read, such as the last phase a child reported.
    pub last: Option<String>,
}

impl Proc {
    /// Waits until the child prints a line holding `prefix`, and returns what follows it.
    pub(crate) fn wait_line(&mut self, prefix: &str, deadline: Instant) -> String {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    self.last = Some(line.clone());
                    // The first line follows libtest's `test child_process ... ` on the same line.
                    if let Some(at) = line.find(prefix) {
                        return line[at + prefix.len()..].trim().to_owned();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    panic!("child {} never printed {prefix}", self.id)
                }
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("child {} ended before it printed {prefix}", self.id)
                }
            }
        }
    }

    /// Reads every line printed so far, without libtest's prefix, keeping the last, and returns
    /// them.
    pub(crate) fn drain(&mut self) -> Vec<String> {
        let mut read = Vec::new();
        while let Ok(line) = self.lines.try_recv() {
            let own = line.rsplit(" ... ").next().unwrap_or(&line).to_owned();
            self.last = Some(own.clone());
            read.push(own);
        }
        read
    }

    /// Kills the child and waits for it. Returns whether the kill ended a live process: the child
    /// died of the signal, rather than having exited on its own first.
    pub(crate) fn kill(&mut self, deadline: Instant) -> bool {
        let sent = self.child.kill().is_ok();
        let status = self.wait(deadline);
        sent && status.signal() == Some(9)
    }

    /// Waits for the child to exit, until the deadline.
    pub(crate) fn wait(&mut self, deadline: Instant) -> ExitStatus {
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "child {} did not exit in time",
                self.id
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Starts child `id` in `role`, with `root` as its home or store.
pub(crate) fn spawn(root: &Path, role: &str, id: u32) -> Proc {
    let mut child = Command::new(std::env::current_exe().expect("this test binary"))
        .args([
            "--exact",
            "child_process",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(ROLE, role)
        .env(ID, id.to_string())
        .env(ROOT, root)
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
        id,
        child,
        lines,
        last: None,
    }
}

/// The children of one test; dropping it kills and reaps every one, waiting at most ten seconds.
#[derive(Default)]
pub(crate) struct Guard(pub Vec<Proc>);

impl Guard {
    pub(crate) fn get(&mut self, id: u32) -> &mut Proc {
        self.0
            .iter_mut()
            .find(|p| p.id == id)
            .expect("a child with this id")
    }

    /// Waits until every child is at the barrier, then lets them all go at once.
    pub(crate) fn release(&mut self, go_dir: &Path, deadline: Instant) {
        for p in &mut self.0 {
            p.wait_line("waiting", deadline);
        }
        std::fs::write(go_dir.join(GO), "").expect("go");
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        for p in &mut self.0 {
            let _ = p.child.kill();
            while Instant::now() < deadline && matches!(p.child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// A pseudo-random number below `below` from `seed`, so a failing run can be repeated.
pub(crate) fn random(seed: &mut u64, below: u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed % below
}
