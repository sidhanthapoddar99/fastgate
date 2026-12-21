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
}

impl Suites {
    /// The run in folder `dir` may take `memory` bytes, or has no limit of its own.
    pub(super) fn open(&mut self, dir: &Claimed, memory: Option<u64>) -> Result<(), String> {
        self.turns = Some(Turns::open(dir, memory)?);
        Ok(())
    }

    /// Takes `bytes` for the suite `id`, or all the run has when that is less. `false` while they
    /// are not free.
    pub(super) fn begin(&mut self, id: &JobId, bytes: u64) -> Result<bool, String> {
        let Some(turns) = &self.turns else {
            return Err("a target cannot start before the run's memory is known".into());
        };
        // A runner whose processes have no known size is held by the run's hard limit alone.
        if bytes == 0 {
            return Ok(true);
        }
        let Some(held) = turns.suite(bytes)? else {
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
            Some(turns) => turns.suites(self.held.values()),
            None => Ok(()),
        }
    }
}
