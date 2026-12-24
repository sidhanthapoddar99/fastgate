//! A machine that another run holds whole, and the runs that wait for it.

use super::Sample;
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(60);

/// Waits until `what` holds.
#[track_caller]
pub(crate) fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !holds() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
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
    until("the run asks the queue", || {
        if run.try_wait().unwrap().is_some() {
            let mut said = String::new();
            run.stdout
                .take()
                .unwrap()
                .read_to_string(&mut said)
                .unwrap();
            panic!("the run did not wait: {said}");
        }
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
