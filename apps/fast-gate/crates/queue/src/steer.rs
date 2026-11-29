//! Steering the queue: holds, releases and cancels. Each one looks at the run and leaves its mark
//! in one admission transaction, so a waiter that starts in between is treated as running, never
//! left a mark it no longer reads.
//!
//! A cancel never signals a process found by scanning. A waiting run reads its cancel at its next
//! check and leaves. A running run's command is ended where its launch record says it runs: its
//! systemd scope, or the process group whose leader is pinned and checked first. A run not started
//! yet sees the cancel before its command starts.

use crate::admit::Queue;
use crate::machine::procs;
use crate::model::RunId;
use crate::store::{Mark, RunState, Stage};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use serde::Serialize;

/// What a cancel reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Reached {
    /// A waiting run, which leaves at its next check.
    Waiter,
    /// A run whose command had not started; it never will.
    BeforeLaunch,
    /// The systemd scope its command runs in, sent SIGTERM.
    Scope { name: String },
    /// The process group its command runs in, sent SIGTERM.
    Group { leader: u32 },
    /// A run whose command had already ended.
    Ended,
    /// A run whose command could not be found: its launch record is gone or unreadable, or its
    /// scope or group was gone by the time the signal was sent. It ends when its command does.
    NotFound,
}

/// One cancelled run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cancelled {
    pub run: RunId,
    pub state: RunState,
    pub reached: Reached,
}

/// Where a running run's command is, as its launch record says.
enum Target {
    Before,
    /// The scope, and whether the command was still starting: then a scope systemd does not know
    /// yet is fine, because the launcher reads the cancel before it starts the command.
    Scope(String, bool),
    Group(u32, u64),
    Ended,
    Unknown,
}

impl Queue {
    /// Holds a waiting run, or every run of a project, now and later.
    pub fn hold(&self, mark: &Mark) -> fast_gate_diag::Result<()> {
        let _a = self.store.admission()?;
        if let Mark::Run(run) = mark {
            match self.store.state(run)? {
                None => return Err(no_such_run(run)),
                Some(RunState::Running) => {
                    let why = format!("run {run} already runs");
                    return Err(Box::new(Diagnostic::error(&code::ALREADY_RUNNING, why)));
                }
                Some(RunState::Waiting) => {}
            }
        }
        self.store.hold(mark)
    }

    /// Removes a hold, and says whether one was there. A run must be in the queue.
    pub fn release(&self, mark: &Mark) -> fast_gate_diag::Result<bool> {
        let _a = self.store.admission()?;
        if let Mark::Run(run) = mark
            && self.store.state(run)?.is_none()
        {
            return Err(no_such_run(run));
        }
        self.store.release(mark)
    }

    /// Cancels one run that waits or runs.
    pub fn cancel(&self, run: &RunId) -> fast_gate_diag::Result<Cancelled> {
        let (state, target) = {
            let _a = self.store.admission()?;
            let state = self.store.state(run)?.ok_or_else(|| no_such_run(run))?;
            self.store.cancel(run)?;
            (state, self.target(run, state))
        };
        let reached = match target {
            None => Reached::Waiter,
            Some(Target::Before) => Reached::BeforeLaunch,
            Some(Target::Ended) => Reached::Ended,
            Some(Target::Unknown) => Reached::NotFound,
            Some(Target::Scope(name, _)) if crate::scope::kill(&name) => Reached::Scope { name },
            Some(Target::Scope(_, true)) => Reached::BeforeLaunch,
            Some(Target::Group(leader, start)) if procs::signal_group(leader, start) => {
                Reached::Group { leader }
            }
            Some(_) => Reached::NotFound,
        };
        Ok(Cancelled {
            run: run.clone(),
            state,
            reached,
        })
    }

    /// Cancels every run of `project` that waits or runs.
    pub fn cancel_project(&self, project: &str) -> fast_gate_diag::Result<Vec<Cancelled>> {
        let scan = self.store.scan()?;
        let runs = scan
            .tickets
            .iter()
            .chain(&scan.stalled)
            .filter(|t| t.who.project == project)
            .map(|t| t.run.clone())
            .chain(
                scan.leases
                    .iter()
                    .filter(|l| l.lease.ticket.who.project == project)
                    .map(|l| l.lease.run().clone()),
            );
        let mut done = Vec::new();
        for run in runs.collect::<Vec<_>>() {
            match self.cancel(&run) {
                Ok(c) => done.push(c),
                Err(d) if d.code.id == code::NO_SUCH_RUN.id => {}
                Err(d) => return Err(d),
            }
        }
        Ok(done)
    }

    /// Where `run`'s command is; `None` for a waiting run.
    fn target(&self, run: &RunId, state: RunState) -> Option<Target> {
        if state == RunState::Waiting {
            return None;
        }
        let Ok(Some(record)) = self.store.launch_record(run) else {
            return Some(Target::Unknown);
        };
        Some(match record.stage {
            Stage::Admitted => Target::Before,
            Stage::Ended => Target::Ended,
            Stage::Launching | Stage::Running | Stage::Unknown => {
                let starting = record.stage == Stage::Launching;
                match (record.scope, record.group) {
                    (Some(scope), _) => Target::Scope(scope, starting),
                    (None, Some((pid, start))) => Target::Group(pid, start),
                    // The starter records the group under the lock and then reads the cancel.
                    (None, None) if starting => Target::Before,
                    (None, None) => Target::Unknown,
                }
            }
        })
    }
}

fn no_such_run(run: &RunId) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_SUCH_RUN,
        format!("no run in the queue has the ID `{run}`"),
    ))
}
