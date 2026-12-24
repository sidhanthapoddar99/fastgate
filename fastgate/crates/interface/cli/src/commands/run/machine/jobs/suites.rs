//! What a run's coordinator writes into the run's table: the test slots and the memory of the
//! suites of other runners and of the shared steps, which run beside the Rust builds and cases, and
//! what the end of each target frees.

use fastgate_base::RunId;
use fastgate_lang_rust::builds::turn::{Lack, Place, Suite, Turns};
use fastgate_run::machine::Allowance;
use fastgate_workspace::config::JobId;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long threads of the run are free beside a suite that waits for more, before it starts on
/// those. Most cases end sooner, and the suite then gets all it asks for.
const SETTLES: Duration = Duration::from_secs(3);

/// The run's table as its coordinator sees it.
#[derive(Default)]
pub(super) struct Suites {
    /// `None` until the run's memory is known, just before its first target starts.
    turns: Option<Turns>,
    /// Why nothing of the run may start any more: a target's processes were not shown gone.
    lost: Option<String>,
    /// The suites that stand in line, each under the run its worker will have, and what it lacked at
    /// its last ask.
    line: BTreeMap<JobId, (RunId, Lack)>,
    /// Since when the run has had free threads while a suite stood in line.
    free: Option<Instant>,
}

impl Suites {
    /// The run at `place` shares `allowance` and one slot for each of its `width` threads.
    pub(super) fn open(
        &mut self,
        place: Place<'_>,
        allowance: Allowance,
        width: u32,
    ) -> Result<(), String> {
        self.turns = Some(Turns::open(place, allowance, width)?);
        Ok(())
    }

    /// The run got more memory: its work shares `allowance` from now on.
    pub(super) fn raise(&self, allowance: Allowance) -> Result<(), String> {
        self.turns
            .as_ref()
            .map_or(Ok(()), |turns| turns.raise(allowance))
    }

    /// Takes the room of the suite whose worker's run is `run`, and gives its slots. The inner
    /// error says what lacks while the room is not free.
    pub(super) fn begin(&mut self, run: &str, suite: Suite) -> Result<Result<u32, Lack>, String> {
        let closed = self.closed()?;
        let unknown = "a target cannot start before the run's memory is known";
        let turns = self.turns.as_ref().ok_or(unknown)?;
        // The run ends once its last worker did, and this suite then counts as not run.
        if closed {
            return Ok(Err(Lack::Memory));
        }
        turns.suite(run, suite)
    }

    /// Takes the room of the suite of `id`, or puts it in line. The slots it got, and the run its
    /// worker gets once it has the room, which stays the same while it waits.
    pub(super) fn start(
        &mut self,
        id: &JobId,
        suite: Suite,
    ) -> Result<Option<(RunId, u32)>, String> {
        let run = self.line.remove(id).map(|(run, _)| run);
        let run = run.unwrap_or_else(RunId::generate);
        match self.begin(run.as_str(), suite)? {
            Ok(slots) => {
                self.free = None;
                return Ok(Some((run, slots)));
            }
            Err(lack) => self.line.insert(id.clone(), (run, lack)),
        };
        Ok(None)
    }

    /// Whether a suite in line starts on fewer threads than it asks for, because some of the run's
    /// `width` have been free for a while and the others stay in use, as by one long case. The room
    /// that comes free is kept for the first suite, so nothing else would use them meanwhile.
    pub(super) fn settles(&mut self, width: u32) -> Result<bool, String> {
        if self.line.is_empty() || self.width(None)? >= width {
            self.free = None;
            return Ok(false);
        }
        let since = self.free.get_or_insert_with(Instant::now);
        Ok(since.elapsed() >= SETTLES)
    }

    /// What the suite of `id` lacks, when it stands in line.
    pub(super) fn lacks(&self, id: &JobId) -> Option<Lack> {
        self.line.get(id).map(|(_, lack)| *lack)
    }

    /// Takes every suite out of the line that `stays` does not name, because one that may not start
    /// now would keep room for nothing.
    pub(super) fn leave(&mut self, stays: impl Fn(&JobId) -> bool) -> Result<(), String> {
        let Some(turns) = &self.turns else {
            return Ok(());
        };
        let gone: Vec<JobId> = self.line.keys().filter(|id| !stays(id)).cloned().collect();
        for id in gone {
            if let Some((run, _)) = self.line.remove(&id) {
                turns.no_suite(run.as_str())?;
            }
        }
        Ok(())
    }

    /// The threads that the run's work uses now, none before its memory is known. With `slots`,
    /// the run has that many from now on, and more can be in use until enough work ended.
    pub(super) fn width(&self, slots: Option<u32>) -> Result<u32, String> {
        let turns = self.turns.as_ref();
        turns.map_or(Ok(0), |turns| turns.width(slots))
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

/// The slots a suite holds on `threads` threads: one for each, but no more than a pool of `planned`
/// processes has workers, because its controller only waits for them.
pub(super) fn slots(threads: u32, planned: Option<u32>) -> u32 {
    planned
        .map_or(threads, |count| threads.min(count.saturating_sub(1)))
        .max(1)
}

/// How many processes a suite starts on `threads` threads. A batch of copies starts all that are
/// `planned`: its config has their number, or the run's plan when the config gives a range. Workers a
/// database broker serves have a `controller` beside them, one worker too. Any other suite, a split
/// one included, has one process for each thread.
pub(super) fn processes(threads: u32, planned: Option<u32>, controller: bool) -> u32 {
    planned.unwrap_or(threads + u32::from(controller))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::fs::claimed::Claimed;

    const GIB: u64 = 1 << 30;

    fn suite(place: u32, processes: u32, each: u64) -> Suite {
        Suite {
            place,
            slots: processes,
            least: processes,
            processes,
            each,
            passes: false,
        }
    }

    fn opened(memory: u64) -> (tempfile::TempDir, Suites, Turns) {
        let dir = tempfile::tempdir().expect("a folder");
        let run = Claimed::claim(&dir.path().join("run")).expect("the run's folder");
        let place = Place {
            run: &run,
            memory: None,
        };
        let allowance = Allowance { memory, most: None };
        let mut suites = Suites::default();
        suites.open(place, allowance, 8).expect("the run's table");
        let worker = Turns::open(place, allowance, 8).expect("a worker's view of it");
        (dir, suites, worker)
    }

    #[test]
    fn a_pools_controller_counts_once_beside_its_workers() {
        for (threads, planned, controller, processes) in [
            (1, None, false, 1),
            (4, None, false, 4),
            (1, None, true, 2),
            (4, None, true, 5),
            (3, Some(4), true, 4),
            (1, Some(3), false, 3),
        ] {
            let counted = super::processes(threads, planned, controller);
            assert_eq!(counted, processes, "{threads} {planned:?} {controller}");
        }
    }

    #[test]
    fn a_pool_holds_a_slot_for_each_worker_that_memory_funds() {
        for (threads, planned, slots) in [
            (4, None, 4),
            (4, Some(3), 2),
            (4, Some(5), 4),
            (2, Some(5), 2),
            (4, Some(1), 1),
        ] {
            assert_eq!(
                super::slots(threads, planned),
                slots,
                "{threads} {planned:?}"
            );
        }
    }

    #[test]
    fn a_suite_holds_its_memory_until_its_processes_are_gone() {
        let (_dir, mut suites, _) = opened(4 * GIB);
        assert_eq!(suites.begin("a", suite(1, 3, GIB)), Ok(Ok(3)));
        assert_eq!(suites.begin("b", suite(2, 2, GIB)), Ok(Err(Lack::Memory)));
        assert_eq!(
            suites.begin("unsized", suite(3, 2, 0)),
            Ok(Err(Lack::Memory)),
            "b first"
        );
        suites.end("a", None).expect("it ended");
        assert_eq!(suites.begin("b", suite(2, 2, GIB)), Ok(Ok(2)));
        assert_eq!(suites.begin("unsized", suite(3, 2, 0)), Ok(Ok(2)));
    }

    #[test]
    fn a_suite_that_waits_lacks_threads_unless_only_its_memory_is_taken() {
        let (_dir, mut suites, _) = opened(4 * GIB);
        assert_eq!(suites.begin("holder", suite(1, 7, 0)), Ok(Ok(7)));
        let begun = suites.begin("a", suite(2, 2, 4 * GIB));
        assert_eq!(begun, Ok(Err(Lack::Threads)));
        assert_eq!(suites.begin("b", suite(3, 1, GIB)), begun, "a first");
        suites.end("holder", None).expect("it ended");
        let begun = suites.begin("b", suite(3, 1, GIB));
        assert_eq!(begun, Ok(Err(Lack::Threads)), "its turn");
        assert_eq!(suites.begin("a", suite(2, 2, 4 * GIB)), Ok(Ok(2)));
        let begun = suites.begin("b", suite(3, 1, GIB));
        assert_eq!(begun, Ok(Err(Lack::Memory)));
    }

    /// A suite keeps its name while it waits, and one that may not start now keeps no room.
    #[test]
    fn a_suite_waits_under_one_name_until_it_leaves() {
        let (_dir, mut suites, _) = opened(4 * GIB);
        let (first, second) = (JobId::Target("a".into()), JobId::Target("b".into()));
        assert_eq!(suites.begin("holder", suite(1, 3, GIB)), Ok(Ok(3)));
        assert_eq!(suites.start(&first, suite(2, 2, GIB)), Ok(None));
        let name = suites.line[&first].clone();
        assert_eq!(suites.start(&first, suite(2, 2, GIB)), Ok(None));
        assert_eq!(suites.line[&first], name);
        assert_eq!(suites.start(&second, suite(3, 1, GIB)), Ok(None), "a first");
        assert_eq!(suites.lacks(&first), Some(Lack::Memory));
        assert_eq!(suites.lacks(&second), Some(Lack::Memory), "as the first");
        suites.leave(|id| *id == second).expect("written");
        let started = suites.start(&second, suite(3, 1, GIB)).expect("an answer");
        assert!(started.is_some(), "nobody waits before it");
        assert!(suites.line.is_empty());
    }

    /// A suite waits a moment for the threads that it asked for, and then starts on those that were
    /// free all that time.
    #[test]
    fn a_suite_settles_for_the_threads_that_stay_free() {
        let (_dir, mut suites, _) = opened(4 * GIB);
        let waits = JobId::Target("a".into());
        assert_eq!(suites.begin("holder", suite(1, 3, 0)), Ok(Ok(3)));
        assert_eq!(suites.settles(8), Ok(false), "nobody waits");
        assert_eq!(suites.start(&waits, suite(2, 8, 0)), Ok(None));
        let later = |suites: &mut Suites| {
            assert_eq!(suites.settles(8), Ok(false), "five are free since now");
            suites.free = suites.free.map(|since| since - SETTLES);
        };
        later(&mut suites);
        assert_eq!(suites.settles(8), Ok(true));
        assert_eq!(suites.settles(3), Ok(false), "the run has no thread left");
        later(&mut suites);
        assert_eq!(suites.settles(8), Ok(true));
        let fewer = Suite {
            least: 4,
            ..suite(2, 8, 0)
        };
        let started = suites.start(&waits, fewer).expect("an answer");
        assert_eq!(started.map(|(_, slots)| slots), Some(5));
        assert_eq!(suites.free, None, "the next one waits its own moment");
    }

    /// Nobody would ever free the lost memory, so whoever waits for it stops with the reason.
    #[test]
    fn after_a_target_that_is_not_shown_gone_nothing_of_the_run_starts() {
        let (_dir, mut suites, worker) = opened(4 * GIB);
        assert_eq!(suites.begin("a", suite(1, 1, GIB)), Ok(Ok(1)));
        suites.end("a", Some("no proof")).expect("it is noted");
        assert_eq!(suites.begin("b", suite(2, 1, GIB)), Ok(Err(Lack::Memory)));
        assert_eq!(
            suites.begin("unsized", suite(3, 1, 0)),
            Ok(Err(Lack::Memory))
        );
        let why = worker
            .suite("c", suite(4, 1, GIB))
            .expect_err("another worker stops");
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
        assert_eq!(
            suites.begin("unsized", suite(3, 1, 0)),
            Ok(Err(Lack::Memory))
        );
    }
}
