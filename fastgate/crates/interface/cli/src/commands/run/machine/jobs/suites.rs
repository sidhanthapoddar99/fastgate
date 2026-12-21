//! The memory that a run's suites of other runners hold beside its Rust builds and cases, and what
//! the end of a target frees.

use fastgate_base::fs::claimed::Claimed;
use fastgate_lang_rust::builds::turn::{Held, Turns};
use fastgate_workspace::config::JobId;
use std::collections::BTreeMap;

/// The run's build turn and memory as its coordinator sees them.
#[derive(Default)]
pub(super) struct Suites {
    /// `None` until the run's memory is known, just before its first target starts.
    turns: Option<Turns>,
    held: BTreeMap<JobId, Held>,
    /// What the shared steps hold while they run.
    steps: Option<Held>,
}

impl Suites {
    /// The run in folder `dir` may take `memory` bytes, or has no limit of its own.
    pub(super) fn open(&mut self, dir: &Claimed, memory: Option<u64>) -> Result<(), String> {
        self.turns = Some(Turns::make(dir, memory)?);
        Ok(())
    }

    fn take(&self, threads: u32) -> Result<Option<Held>, String> {
        match &self.turns {
            Some(turns) => turns.suite(threads),
            None => Err("a target cannot start before the run's memory is known".into()),
        }
    }

    /// Takes the memory of the shared steps, which start before anything else does.
    pub(super) fn begin_steps(&mut self, threads: u32) -> Result<(), String> {
        self.steps = self.take(threads)?;
        self.publish()
    }

    pub(super) fn end_steps(&mut self) -> Result<(), String> {
        self.steps = None;
        self.publish()
    }

    /// Takes the memory of the suite `id` on `threads` threads. `false` while it is not free.
    pub(super) fn begin(&mut self, id: &JobId, threads: u32) -> Result<bool, String> {
        let Some(held) = self.take(threads)? else {
            return Ok(false);
        };
        self.held.insert(id.clone(), held);
        self.publish()?;
        Ok(true)
    }

    /// The worker of `id`, whose run was `run`, ended. A suite whose processes are not shown `gone`
    /// keeps its memory, and a build it left behind keeps the run's later builds from starting.
    pub(super) fn end(&mut self, id: &JobId, run: &str, gone: bool) -> Result<(), String> {
        if let Some(turns) = &self.turns {
            turns.ended(run, gone)?;
        }
        if gone && self.held.remove(id).is_some() {
            self.publish()?;
        }
        Ok(())
    }

    fn publish(&self) -> Result<(), String> {
        match &self.turns {
            Some(turns) => turns.suites(self.held.values().chain(&self.steps)),
            None => Ok(()),
        }
    }
}
