//! A machine that another run holds whole, and the runs that wait for it.

use super::Sample;
use fastgate_base::test_wait::{HUNG, LOOK, until};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::os::fd::AsFd;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

/// Waits until `what` holds while `child` runs. When the child ends first or hangs, the test fails
/// with what the child said.
#[track_caller]
pub(crate) fn until_beside(child: &mut Child, what: &str, mut holds: impl FnMut() -> bool) {
    let began = Instant::now();
    loop {
        // The look comes after, so what the child did just before its end counts.
        let over = child.try_wait().unwrap();
        if holds() {
            return;
        }
        if over.is_none() && began.elapsed() < HUNG {
            std::thread::sleep(LOOK);
            continue;
        }
        let _ = child.kill();
        let how = over.map_or("it hung".into(), |status| format!("it ended with {status}"));
        panic!("{how} before {what}\n{}", said(child));
    }
}

/// What `child` wrote to the pipes that the test holds.
fn said(child: &mut Child) -> String {
    /// Adds what is in `pipe` now, because a program that `child` started can hold it open.
    fn add(pipe: Option<&mut (impl Read + AsFd)>, bytes: &mut Vec<u8>) {
        if let Some(pipe) = pipe {
            let _ = rustix::io::ioctl_fionbio(&*pipe, true);
            let _ = pipe.read_to_end(bytes);
        }
    }
    let mut bytes = Vec::new();
    add(child.stdout.as_mut(), &mut bytes);
    add(child.stderr.as_mut(), &mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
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
    holder: Child,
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
        let holder = project
            .kept_command()
            .envs(env.to_vec())
            .args(threads)
            .args(["--", "sh", "-c", hold])
            .arg(marks.path())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let held = marks.path().join("held");
        until("the machine is held", || held.exists());
        Self {
            project,
            marks,
            holder,
        }
    }

    /// Starts fastgate with `args` and waits until it asks the queue, for the ticket it wrote.
    pub(crate) fn waiting(&self, args: &[&str], env: &[(&str, &str)]) -> (Child, Value) {
        self.waiting_for(self.project.kept_command().args(args).envs(env.to_vec()))
    }

    pub(crate) fn waiting_for(&self, command: &mut Command) -> (Child, Value) {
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
pub(crate) fn asking(project: &Sample, command: &mut Command) -> (Child, Value) {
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

pub(crate) fn piped(command: &mut Command) -> Child {
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}
