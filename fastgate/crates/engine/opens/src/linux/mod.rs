//! The recorder for Linux. One thread of this process puts the filter on itself and starts the
//! recorded programs, so each of them has the filter from its first call and this process needs
//! nothing from them. Another thread without the filter answers the kernel: it notes what a call
//! names and then lets the kernel make it. A static program, a system call without a library and a
//! process that is killed are all seen, because the kernel asks before it acts.

mod calls;
mod kernel;
mod reader;
mod record;

use crate::{Opened, Scope};
use reader::Reader;
use record::Record;
use std::io;
use std::os::fd::OwnedFd;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::{Builder, JoinHandle};

type Ask = (Command, mpsc::SyncSender<io::Result<Child>>);

/// Starts programs one after another and records what each opens.
pub struct Recorder {
    starts: mpsc::SyncSender<Ask>,
    record: Arc<Mutex<Record>>,
    /// The thread that answers the kernel. Without it, a recorded call fails.
    answers: JoinHandle<()>,
}

impl Recorder {
    /// Fails where the kernel or the container around this process does not let a program filter
    /// the calls of those that it starts.
    pub fn start() -> io::Result<Self> {
        let record = Arc::new(Mutex::new(Record::default()));
        let (hand, listener) = mpsc::sync_channel::<OwnedFd>(1);
        let notes = Arc::clone(&record);
        // This thread comes first, because one that the filtered thread starts has the filter too.
        let answers = Builder::new().name("opens-answer".into()).spawn(move || {
            if let Ok(listener) = listener.recv() {
                answer(&listener, &notes);
            }
        })?;
        let (starts, asked) = mpsc::sync_channel::<Ask>(1);
        let (ready, is_ready) = mpsc::sync_channel(1);
        Builder::new().name("opens-start".into()).spawn(move || {
            let installed = kernel::install(&calls::filter()).and_then(|listener| {
                hand.send(listener)
                    .map_err(|_| io::Error::other("the recorder has no thread to answer"))
            });
            let works = installed.is_ok();
            let _ = ready.send(installed);
            for (mut command, started) in asked.into_iter().take_while(|_| works) {
                let _ = started.send(command.spawn());
            }
        })?;
        is_ready.recv().map_err(|_| gone())??;
        Ok(Self {
            starts,
            record,
            answers,
        })
    }

    /// Starts `command` and records it from its first call. The program before it and all that it
    /// started must have ended.
    pub fn spawn(&self, command: Command, scope: Scope) -> io::Result<Child> {
        *self.record.lock().unwrap_or_else(PoisonError::into_inner) = Record::new(scope);
        let (started, child) = mpsc::sync_channel(1);
        self.starts.send((command, started)).map_err(|_| gone())?;
        child.recv().map_err(|_| gone())?
    }

    /// What the last program opened. It and all that it started must have ended.
    pub fn take(&self) -> Opened {
        let record = std::mem::take(&mut *self.record.lock().unwrap_or_else(|gone| {
            let mut record = gone.into_inner();
            record.0.opened.doubt("the recorder failed");
            record
        }));
        let mut opened = record.0.opened;
        if self.answers.is_finished() {
            opened.doubt("the recorder stopped");
        }
        opened
    }
}

fn gone() -> io::Error {
    io::Error::other("the recorder stopped")
}

/// Notes each call and lets it go, until the last process under the filter has ended. A call is
/// noted before the kernel makes it, so a program that has ended left nothing unnoted.
fn answer(listener: &OwnedFd, record: &Mutex<Record>) {
    while let Ok(Some(call)) = kernel::next(listener) {
        {
            let mut record = record.lock().unwrap_or_else(PoisonError::into_inner);
            record.note(&Reader { listener, call });
        }
        if kernel::let_go(listener, &call).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
