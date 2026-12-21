//! A Cargo call's turn among the builds of its run, and the memory its compilers may take.
//!
//! The call waits until no other build of the run goes on, then until the memory of its jobs is
//! free, and holds both until its processes are gone. It never holds the run's turn while it waits
//! for a lock that another build may hold: a target takes its group's record before the turn, and
//! gives the turn back before it takes the lock of an output folder's retries. Nor does it wait
//! for a test slot while it holds the turn or any memory, because the case on that slot may wait
//! for that memory. A call that needs slots has them before it asks.

use crate::builds::turn::{Held, Turn, Turns};
use crate::jobs::Funding;
use crate::runner::pool::slots::Member;
use crate::runner::{clock, incomplete, remaining};
use fastgate_exec::process::Retire;
use fastgate_run::contract::RunCtx;
use fastgate_run::process::Ended;
use std::time::{Duration, Instant};

/// How often a call that waits looks again.
const TICK: Duration = Duration::from_millis(10);
/// A shorter wait is not worth a line in the target's log.
const WORTH_A_NOTE: Duration = Duration::from_secs(1);

/// What one Cargo call holds of its run until this is dropped, and its compiler jobs, when the run
/// sets them.
pub(in crate::runner) struct Funded {
    jobs: Option<u32>,
    turn: Option<Turn>,
    memory: Held,
}

/// The jobs of a build: the run's whole width, or fewer when the target's own variables ask for
/// fewer.
pub(in crate::runner) fn whole_run(ctx: &RunCtx<'_>) -> impl FnOnce(&Funding) -> u32 {
    |funding| crate::jobs::within(funding.width, &ctx.run.env)
}

impl Funded {
    /// A call that no other build of the run goes on beside.
    pub(in crate::runner) fn own() -> Self {
        Self::of(None)
    }

    /// A call of `jobs` compiler jobs whose caller holds what it needs.
    pub(in crate::runner) fn of(jobs: Option<u32>) -> Self {
        Self {
            jobs,
            turn: None,
            memory: Held::default(),
        }
    }

    pub(in crate::runner) fn jobs(&self) -> Option<u32> {
        self.jobs
    }

    /// The variables the call runs with: none when the target's own share stands.
    pub(in crate::runner) fn env(&self) -> Vec<(String, String)> {
        self.jobs.map(crate::jobs::variable).into_iter().collect()
    }

    /// What still needs holding once the call ended as `end`. Cargo that exited by itself first
    /// waited for every compiler job it started, so the run's next build may begin while this
    /// target's early cases still run. Cargo that was killed or ended by a signal may have left
    /// compiler jobs behind, so all of it stays until its tree is shown retired.
    pub(in crate::runner) fn after(self, end: &Ended) -> Option<Self> {
        (end.killed || end.exit.is_none()).then_some(self)
    }

    /// Ends the call's hold once its processes are shown gone, as `retired` says.
    pub(in crate::runner) fn settle(self, retired: &fastgate_diag::Result<Retire>) {
        if !matches!(retired, Ok(Retire::Clean)) {
            self.keep();
        }
    }

    /// Keeps all of it until this worker ends, for a call whose tree was not shown retired. The
    /// turn keeps its owner's name then, so no build follows before the coordinator allows it.
    pub(in crate::runner) fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for Funded {
    fn drop(&mut self) {
        if let Some(turn) = self.turn.take() {
            turn.end();
        }
    }
}

/// Waits for the run's turn and the memory for a call of up to `width` jobs. Meanwhile the
/// target's clock stands still, and the run's other targets may use the slots of `lends`.
pub(in crate::runner) fn fund(
    ctx: &RunCtx<'_>,
    funding: Option<&Funding>,
    width: impl FnOnce(&Funding) -> u32,
    lends: Option<&Member>,
    deadline: Instant,
) -> fastgate_diag::Result<Funded> {
    let Some(funding) = funding else {
        return Ok(Funded::own());
    };
    let refused = |why: String| incomplete(ctx, why);
    let width = width(funding);
    let began = Instant::now();
    let again = || {
        if let Some(member) = lends {
            member.give_all();
        }
        fastgate_base::trace::record_poll_wakeup();
        clock::wait(TICK);
        remaining(ctx, deadline)
    };
    let turns = Turns::open(ctx.invocation_folder, funding.memory).map_err(refused)?;
    let line = turns.wait(funding.place).map_err(refused)?;
    let turn = loop {
        if let Some(turn) = line.take(&funding.member).map_err(refused)? {
            break turn;
        }
        again()?;
    };
    drop(line);
    // Dropped on every way out from here, so a call that never starts gives its turn back.
    let mut funded = Funded {
        jobs: None,
        turn: Some(turn),
        memory: Held::default(),
    };
    let mut collecting = turns.collect();
    funded.jobs = loop {
        if let Some(jobs) = collecting.ready(width).map_err(refused)? {
            break Some(jobs);
        }
        again()?;
    };
    funded.memory = collecting.done();
    let waited = began.elapsed();
    if waited > WORTH_A_NOTE {
        ctx.launcher.note(&format!(
            "fastgate: waited {:.1} s for the run's other builds and their memory",
            waited.as_secs_f64()
        ));
    }
    Ok(funded)
}
