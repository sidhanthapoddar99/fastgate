//! What a run's coordinator writes into the run's memory table: the memory of the suites of other
//! runners, which run beside the Rust builds and cases, and what the end of each target frees.

use fastgate_base::fs::claimed::Claimed;
use fastgate_lang_rust::builds::turn::Turns;
use fastgate_run::machine::Allowance;

/// The run's memory table as its coordinator sees it.
#[derive(Default)]
pub(super) struct Suites {
    /// `None` until the run's memory is known, just before its first target starts.
    turns: Option<Turns>,
    /// A target's processes were not shown gone, so nothing of the run may start any more.
    lost: bool,
}

impl Suites {
    /// The run in folder `dir` shares `allowance`.
    pub(super) fn open(&mut self, dir: &Claimed, allowance: Allowance) -> Result<(), String> {
        self.turns = Some(Turns::open(dir, allowance)?);
        Ok(())
    }

    /// Takes the memory of the suite whose worker's run is `run`, for `processes` that take at most
    /// `each` bytes, or all the run has when that is less. `false` while it is not free.
    pub(super) fn begin(&mut self, run: &str, processes: u32, each: u64) -> Result<bool, String> {
        let Some(turns) = &self.turns else {
            return Err("a target cannot start before the run's memory is known".into());
        };
        // The run ends once its last worker did, and this suite then counts as not run.
        if self.lost {
            return Ok(false);
        }
        // A runner whose processes have no known size is held by the run's hard limit alone.
        if each == 0 {
            return Ok(true);
        }
        turns.suite(run, processes, each)
    }

    /// The worker whose run was `run` ended. All it held is free again once its processes are shown
    /// gone. `unretired` says why that could not be shown: they may still take that memory, so
    /// nothing more of the run starts.
    pub(super) fn end(&mut self, run: &str, unretired: Option<&str>) -> Result<(), String> {
        self.lost |= unretired.is_some();
        match &self.turns {
            Some(turns) => turns.settle(run, unretired),
            None => Ok(()),
        }
    }
}
