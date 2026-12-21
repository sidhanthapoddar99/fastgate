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

/// How many processes a suite starts on `threads` threads. A pool of pytest workers has a
/// controller beside them. A `fixed` batch counts it among its threads, a batch of a range has its
/// count, `planned`, in the run's plan, and any other pool has a thread for each worker alone.
pub(super) fn processes(threads: u32, planned: Option<u32>, fixed: bool) -> u32 {
    planned.unwrap_or(threads + u32::from(threads > 1 && !fixed))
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
        for (threads, planned, fixed, processes) in [
            (1, None, false, 1),
            (4, None, false, 5),
            (4, None, true, 4),
            (3, Some(4), false, 4),
        ] {
            assert_eq!(super::processes(threads, planned, fixed), processes);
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
        let why = worker
            .suite("c", 1, GIB)
            .err()
            .expect("another worker stops");
        assert!(why.contains("no proof"), "{why}");
    }
}
