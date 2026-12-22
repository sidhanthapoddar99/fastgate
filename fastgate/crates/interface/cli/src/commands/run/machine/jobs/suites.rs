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
    /// Why nothing of the run may start any more: a target's processes were not shown gone.
    lost: Option<String>,
}

impl Suites {
    /// The run in folder `dir` shares `allowance`.
    pub(super) fn open(&mut self, dir: &Claimed, allowance: Allowance) -> Result<(), String> {
        self.turns = Some(Turns::open(dir, allowance)?);
        Ok(())
    }

    /// The run got more memory: its work shares `allowance` from now on.
    pub(super) fn raise(&self, allowance: Allowance) -> Result<(), String> {
        self.turns
            .as_ref()
            .map_or(Ok(()), |turns| turns.raise(allowance))
    }

    /// Takes the memory of the suite whose worker's run is `run`, for `processes` that take at most
    /// `each` bytes, or all the run has when that is less. `false` while it is not free.
    pub(super) fn begin(&mut self, run: &str, processes: u32, each: u64) -> Result<bool, String> {
        if self.turns.is_none() {
            return Err("a target cannot start before the run's memory is known".into());
        }
        // The run ends once its last worker did, and this suite then counts as not run.
        if self.closed()? {
            return Ok(false);
        }
        let Some(turns) = &self.turns else {
            return Ok(false);
        };
        // A runner whose processes have no known size is held by the run's hard limit alone.
        if each == 0 {
            return Ok(true);
        }
        turns.suite(run, processes, each)
    }

    /// The worker whose run is `run` starts next, for a target that may build, as number `place` of
    /// the run.
    pub(super) fn starts(&self, run: &str, place: u32) -> Result<(), String> {
        self.turns
            .as_ref()
            .map_or(Ok(()), |turns| turns.starts(run, place))
    }

    /// Whether nothing more of the run may start: a target's processes were not shown gone, as the
    /// coordinator saw or a worker wrote into the table.
    pub(super) fn closed(&mut self) -> Result<bool, String> {
        if self.lost.is_none()
            && let Some(turns) = &self.turns
        {
            self.lost = turns.refusal()?;
        }
        Ok(self.lost.is_some())
    }

    /// The run of the worker whose build runs now, and its compiler jobs; none before the run's
    /// memory is known. With `most`, a later build starts with no more jobs than that.
    pub(super) fn building(&self, most: Option<u32>) -> Result<Option<(String, u32)>, String> {
        let turns = self.turns.as_ref();
        turns.map_or(Ok(None), |turns| turns.building(most))
    }

    /// The run's table, for a worker's start to look at it once more just before it begins.
    pub(super) fn table(&self) -> Option<Turns> {
        self.turns.clone()
    }

    /// Why nothing of the run may start any more, once that is so.
    pub(super) fn refusal(&self) -> Option<&str> {
        self.lost.as_deref()
    }

    /// The worker whose run was `run` ended. All it held is free again once its processes are shown
    /// gone. `unretired` says why that could not be shown: they may still take that memory, so
    /// nothing more of the run starts.
    pub(super) fn end(&mut self, run: &str, unretired: Option<&str>) -> Result<(), String> {
        if self.lost.is_none() {
            self.lost = unretired.map(str::to_owned);
        }
        match &self.turns {
            Some(turns) => turns.settle(run, unretired),
            None => Ok(()),
        }
    }
}

/// How many processes a suite starts on `threads` threads. A batch of a range has its count,
/// `planned`, in the run's plan, and a `fixed` batch counts its controller among its threads.
/// Workers a database broker serves have a `controller` beside them, one worker too. Any other
/// suite, a split one included, has one process for each thread.
pub(super) fn processes(threads: u32, planned: Option<u32>, fixed: bool, controller: bool) -> u32 {
    planned.unwrap_or(threads + u32::from(controller && !fixed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn opened(memory: u64) -> (tempfile::TempDir, Suites, Turns) {
        let dir = tempfile::tempdir().expect("a folder");
        let run = Claimed::claim(&dir.path().join("run")).expect("the run's folder");
        let allowance = Allowance { memory, most: None };
        let mut suites = Suites::default();
        suites.open(&run, allowance).expect("the run's table");
        let worker = Turns::open(&run, allowance).expect("a worker's view of it");
        (dir, suites, worker)
    }

    #[test]
    fn a_pools_controller_counts_once_beside_its_workers() {
        for (threads, planned, fixed, controller, processes) in [
            (1, None, false, false, 1),
            (4, None, false, false, 4),
            (1, None, false, true, 2),
            (4, None, false, true, 5),
            (4, None, true, true, 4),
            (3, Some(4), false, true, 4),
        ] {
            let counted = super::processes(threads, planned, fixed, controller);
            assert_eq!(
                counted, processes,
                "{threads} {planned:?} {fixed} {controller}"
            );
        }
    }

    #[test]
    fn a_suite_holds_its_memory_until_its_processes_are_gone() {
        let (_dir, mut suites, _) = opened(4 * GIB);
        assert_eq!(suites.begin("a", 3, GIB), Ok(true));
        assert_eq!(suites.begin("b", 2, GIB), Ok(false));
        assert_eq!(suites.begin("unsized", 2, 0), Ok(true));
        suites.end("a", None).expect("it ended");
        assert_eq!(suites.begin("b", 2, GIB), Ok(true));
    }

    /// Nobody would ever free the lost memory, so whoever waits for it stops with the reason.
    #[test]
    fn after_a_target_that_is_not_shown_gone_nothing_of_the_run_starts() {
        let (_dir, mut suites, worker) = opened(4 * GIB);
        assert_eq!(suites.begin("a", 1, GIB), Ok(true));
        suites.end("a", Some("no proof")).expect("it is noted");
        assert_eq!(suites.begin("b", 1, GIB), Ok(false));
        assert_eq!(suites.begin("unsized", 1, 0), Ok(false));
        let why = worker.suite("c", 1, GIB).expect_err("another worker stops");
        assert!(why.contains("no proof"), "{why}");
    }

    /// A worker that keeps memory it could not show free writes so into the table, and the
    /// coordinator then starts no target, a Rust one included, before it hears from that worker.
    #[test]
    fn a_refusal_a_worker_wrote_closes_the_run() {
        let (_dir, mut suites, worker) = opened(4 * GIB);
        assert_eq!(suites.closed(), Ok(false));
        worker
            .settle("a", Some("the memory of `a` stays charged"))
            .expect("written");
        assert_eq!(suites.closed(), Ok(true));
        assert_eq!(suites.refusal(), Some("the memory of `a` stays charged"));
        assert_eq!(suites.begin("unsized", 1, 0), Ok(false));
    }
}
