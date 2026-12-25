//! What a run's coordinator writes into the run's table: the test slots and the memory of the
//! suites of other runners and of the recipes, which run beside the Rust builds and cases, and
//! what the end of each target frees.

use fastgate_base::RunId;
use fastgate_lang_rust::builds::turn;
use fastgate_queue::run_table::{Place, Suite, Turns};
use fastgate_schedule::run_table::{Allowance, Lack};
use fastgate_workspace::config::JobId;
use std::collections::BTreeMap;

/// The run's table as its coordinator sees it.
#[derive(Default)]
pub(super) struct Suites {
    /// `None` until the run's memory is known, just before its first target starts.
    turns: Option<Turns>,
    /// The slots of each suite and of each part of the recipes, by its run, until its processes are
    /// shown gone. The table has them too, but every pass of the dispatch asks for them.
    held: BTreeMap<String, u32>,
    /// Whether a suite has work for one more process than it may start, as the table said at the last
    /// look, and how often such a look found another state than the one before it.
    wishes: bool,
    moves: usize,
    /// Why nothing of the run may start any more: a target's processes were not shown gone.
    lost: Option<String>,
    /// Whether that was a worker that ended, so what it held may still be in use.
    unproved: bool,
    /// The suites that stand in line, each under the run its worker will have, and what it lacked at
    /// its last ask.
    line: BTreeMap<JobId, (RunId, Lack)>,
}

impl Suites {
    /// The run at `place` shares `allowance` and one slot for each of its `width` threads.
    pub(super) fn open(
        &mut self,
        place: Place<'_>,
        allowance: Allowance,
        width: u32,
    ) -> Result<(), String> {
        self.turns = Some(turn::open(place, allowance, width)?);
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
        let begun = turns.suite(run, suite)?;
        if let Ok(slots) = begun {
            self.held.insert(run.to_owned(), slots);
        }
        Ok(begun)
    }

    /// The slots that the worker whose run is `run` holds itself: none for a Rust target, because
    /// each of its cases takes a slot of its own.
    pub(super) fn slots(&self, run: &str) -> u32 {
        self.held.get(run).copied().unwrap_or(0)
    }

    /// The slots that the suites and the recipes hold, with those of a worker that was not shown gone.
    pub(super) fn held(&self) -> u32 {
        self.held.values().copied().fold(0, u32::saturating_add)
    }

    /// Looks at what the suites hold by now. One that starts its processes one by one gives back the
    /// slot of each that ended, and may get another one.
    pub(super) fn look(&mut self) -> Result<(), String> {
        let Some(turns) = self.turns.as_ref().filter(|_| !self.held.is_empty()) else {
            self.wishes = false;
            return Ok(());
        };
        let (now, wishes) = turns.suites()?;
        let mut moved = std::mem::replace(&mut self.wishes, wishes) != wishes;
        for (run, held) in &mut self.held {
            if let Some(slots) = now.get(run) {
                moved |= std::mem::replace(held, *slots) != *slots;
            }
        }
        self.moves += usize::from(moved);
        Ok(())
    }

    /// Whether a suite could use one more slot than it has.
    pub(super) fn wishes(&self) -> bool {
        self.wishes
    }

    /// How often what the suites hold or could use has changed while they ran.
    pub(super) fn moves(&self) -> usize {
        self.moves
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
            Ok(slots) => return Ok(Some((run, slots))),
            Err(lack) => self.line.insert(id.clone(), (run, lack)),
        };
        Ok(None)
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

    /// Whether the worker whose run is `run` must keep its tests back, because its target comes after
    /// one that has not ended.
    pub(super) fn holds(&self, run: &str, holds: bool) -> Result<(), String> {
        self.turns
            .as_ref()
            .map_or(Ok(()), |turns| turns.holds(run, holds))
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

    /// Whether the processes of a worker that ended were not shown gone.
    pub(super) fn unproved(&self) -> bool {
        self.unproved
    }

    /// The worker whose run was `run` ended. All it held is free again once its processes are shown
    /// gone. `unretired` says why that could not be shown: they may still take that memory, so
    /// nothing more of the run starts.
    pub(super) fn end(&mut self, run: &str, unretired: Option<&str>) -> Result<(), String> {
        if self.lost.is_none() {
            self.lost = unretired.map(str::to_owned);
        }
        if unretired.is_some() {
            self.unproved = true;
        } else {
            self.held.remove(run);
        }
        match &self.turns {
            Some(turns) => turns.settle(run, unretired),
            None => Ok(()),
        }
    }
}

/// How many processes a suite starts on `threads` threads: those that its own arguments name, when
/// their number is `fixed`. Workers that a `controller` starts have it beside them, one worker too.
/// Any other suite, a split one included, has one process for each thread.
pub(super) fn processes(threads: u32, fixed: Option<u32>, controller: bool) -> u32 {
    fixed.unwrap_or(threads + u32::from(controller))
}

#[cfg(test)]
mod tests;
