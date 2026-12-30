//! A machine that another run holds whole, and the runs that wait for it.

use super::Sample;
use fastgate_base::test_wait::{HUNG, LOOK};
use serde_json::Value;
use std::fs;
use std::io::{self, Read};
use std::ops::{Deref, DerefMut};
use std::os::fd::AsFd;
use std::process::{Child, Command, Output, Stdio};
use std::time::Instant;

/// Waits until `what` holds while `child` runs. When the child ends first or hangs, the test fails
/// with what the child said.
#[track_caller]
pub(crate) fn until_beside(child: &mut Child, what: &str, holds: impl FnMut() -> bool) {
    until_beside_all(&mut [child], what, holds);
}

/// Any one of the children can be the one meant to give the signal.
#[track_caller]
pub(crate) fn until_beside_all(
    children: &mut [impl DerefMut<Target = Child>],
    what: &str,
    mut holds: impl FnMut() -> bool,
) {
    let began = Instant::now();
    loop {
        // The look comes after, so what the child did just before its end counts.
        let ended = children.iter_mut().find_map(|child| {
            let status = child.try_wait().expect("fixture status")?;
            Some((child, status))
        });
        if holds() {
            return;
        }
        if let Some((child, status)) = ended {
            panic!("it ended with {status} before {what}\n{}", said(child));
        }
        if began.elapsed() >= HUNG {
            let mut output = String::new();
            for child in &mut *children {
                stop(child);
                output.push_str(&said(child));
            }
            panic!("it hung before {what}\n{output}");
        }
        std::thread::sleep(LOOK);
    }
}

/// A grandchild can still hold the pipe open or keep writing to it.
fn read_available(pipe: &mut (impl Read + AsFd), bytes: &mut Vec<u8>) {
    rustix::io::ioctl_fionbio(&*pipe, true).expect("nonblocking fixture pipe");
    if let Err(error) = pipe.take(1024 * 1024).read_to_end(bytes)
        && error.kind() != io::ErrorKind::WouldBlock
    {
        panic!("read fixture pipe: {error}");
    }
}

fn said(child: &mut Child) -> String {
    let mut bytes = b"stdout:\n".to_vec();
    if let Some(pipe) = child.stdout.as_mut() {
        read_available(pipe, &mut bytes);
    }
    bytes.extend_from_slice(b"\nstderr:\n");
    if let Some(pipe) = child.stderr.as_mut() {
        read_available(pipe, &mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// A test can panic before it gets to the wait, or while a second child is still running.
pub(crate) struct Running(Option<Child>);

impl Running {
    pub(crate) fn new(child: Child) -> Self {
        Self(Some(child))
    }

    pub(crate) fn into_child(mut self) -> Child {
        self.0.take().expect("child")
    }

    pub(crate) fn wait_with_output(self) -> io::Result<Output> {
        self.into_child().wait_with_output()
    }
}

impl From<Child> for Running {
    fn from(child: Child) -> Self {
        Self::new(child)
    }
}

impl Deref for Running {
    type Target = Child;

    fn deref(&self) -> &Child {
        self.0.as_ref().expect("child")
    }
}

impl DerefMut for Running {
    fn deref_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child")
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            stop(child);
        }
    }
}

/// How many requests the queue of `project` has numbered, or nothing when it numbered none.
pub(crate) fn tickets(project: &Sample) -> String {
    let seq = project.runtime().join("fastgate/queue/v5/seq");
    fs::read_to_string(seq).unwrap_or_default()
}

/// Another run that holds every thread of the sample's machine until it is let go.
pub(crate) struct Busy<'a> {
    project: &'a Sample,
    marks: tempfile::TempDir,
    holder: Running,
}

impl<'a> Busy<'a> {
    pub(crate) fn new(project: &'a Sample) -> Self {
        Self::holding(project, "1-9999", &[])
    }

    /// Holds `threads` alone, on the machine that `env` gives.
    pub(crate) fn holding(project: &'a Sample, threads: &str, env: &[(&str, &str)]) -> Self {
        let marks = tempfile::tempdir().unwrap();
        let hold = "touch \"$0/held\"; until [ -e \"$0/free\" ]; do sleep 0.02; done";
        let threads = ["queue", "exec", "--threads", threads, "--memory", "64MiB"];
        let mut holder = piped(
            project
                .kept_command()
                .envs(env.to_vec())
                .args(threads)
                .args(["--", "sh", "-c", hold])
                .arg(marks.path()),
        );
        let held = marks.path().join("held");
        until_beside(&mut holder, "the machine is held", || held.exists());
        Self {
            project,
            marks,
            holder,
        }
    }

    /// Starts fastgate with `args` and waits until it asks the queue, for the ticket it wrote.
    pub(crate) fn waiting(&self, args: &[&str], env: &[(&str, &str)]) -> (Running, Value) {
        self.waiting_for(self.project.kept_command().args(args).envs(env.to_vec()))
    }

    pub(crate) fn waiting_for(&self, command: &mut Command) -> (Running, Value) {
        asking(self.project, command)
    }

    pub(crate) fn free(mut self) {
        fs::write(self.marks.path().join("free"), "").unwrap();
        assert!(self.holder.wait().unwrap().success());
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let _ = fs::write(self.marks.path().join("free"), "");
        let _ = self.holder.wait();
    }
}

/// Starts `command`, a fastgate in `project`, and waits until it asks the queue, for its ticket.
pub(crate) fn asking(project: &Sample, command: &mut Command) -> (Running, Value) {
    let mut run = piped(command);
    // A run's ID ends in its process ID, and a gate's holds it in base 16.
    let names = [format!("-{}.json", run.id()), format!("-{:x}-", run.id())];
    let mut ticket = Value::Null;
    until_beside(&mut run, "the run asks the queue", || {
        let mut entries = project.queue_entries("tickets");
        let own = entries.find(|entry| {
            let file = entry.file_name().to_string_lossy().into_owned();
            names.iter().any(|name| file.contains(name))
        });
        let text = own.and_then(|entry| fs::read(entry.path()).ok());
        ticket = text
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        !ticket.is_null()
    });
    (run, ticket)
}

pub(crate) fn piped(command: &mut Command) -> Running {
    Running::new(
        command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

/// Wait for a sign on a pipe taken from the child. Return all bytes read, even past the sign.
#[track_caller]
pub(crate) fn until_output(
    child: &mut Child,
    pipe: &mut (impl Read + AsFd),
    what: &str,
    mut ready: impl FnMut(&[u8]) -> bool,
) -> Vec<u8> {
    // The ordinary failure report can only see the pipes still attached to the child.
    struct Taken(Vec<u8>);
    impl Drop for Taken {
        fn drop(&mut self) {
            if std::thread::panicking() && !self.0.is_empty() {
                eprintln!("output already read\n{}", String::from_utf8_lossy(&self.0));
            }
        }
    }
    let mut seen = Taken(Vec::new());
    until_beside(child, what, || {
        read_available(pipe, &mut seen.0);
        ready(&seen.0)
    });
    rustix::io::ioctl_fionbio(&*pipe, false).expect("restore fixture pipe");
    std::mem::take(&mut seen.0)
}
