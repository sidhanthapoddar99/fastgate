//! A Cargo call's turn among the builds of its run, and the memory its compilers may take.
//!
//! The call waits until no other build of the run goes on and the memory of its jobs is free. It
//! holds both until its processes are shown gone. While it holds them it waits for no lock, no test
//! slot and no more memory: a target takes its group's record before the turn, gives the turn back
//! before it takes the lock of an output folder's retries, and has the slots it needs before it
//! asks. If its processes cannot be shown gone the target ends at once, so the run can settle it.

use crate::builds::turn::{Grant, Turns};
use crate::jobs::Funding;
use crate::runner::pool::slots::Member;
use crate::runner::{clock, incomplete, remaining};
use fastgate_exec::process::Retire;
use fastgate_run::contract::RunCtx;
use std::time::{Duration, Instant};

/// How often a call that waits looks again.
const TICK: Duration = Duration::from_millis(10);
/// A shorter wait is not worth a line in the target's log.
const WORTH_A_NOTE: Duration = Duration::from_secs(1);

/// What one Cargo call holds of its run until this is dropped, and its compiler jobs, when the run
/// sets them.
pub(in crate::runner) struct Funded {
    jobs: Option<u32>,
    grant: Option<Grant>,
}

/// The jobs of a build: the run's whole width, or fewer when the target's own variables ask for
/// fewer.
pub(in crate::runner) fn whole_run(ctx: &RunCtx<'_>) -> impl FnOnce(&Funding) -> u32 {
    |funding| crate::jobs::within(funding.width, &ctx.run.env)
}

impl Funded {
    /// A call that no other build of the run goes on beside.
    pub(in crate::runner) fn own() -> Self {
        Self {
            jobs: None,
            grant: None,
        }
    }

    /// A call of one compiler job on the memory of `grant`, which is no build's turn.
    pub(in crate::runner) fn one_job(grant: Option<Grant>) -> Self {
        Self {
            jobs: Some(1),
            grant,
        }
    }

    pub(in crate::runner) fn jobs(&self) -> Option<u32> {
        self.jobs
    }

    /// The variables the call runs with: none when the target's own share stands.
    pub(in crate::runner) fn env(&self) -> Vec<(String, String)> {
        self.jobs.map(crate::jobs::variable).into_iter().collect()
    }

    /// Gives all of it back once the call's processes are gone, as `retired` says. Otherwise they
    /// may still run, so it stays held, however the call itself ended, and the error says why.
    pub(in crate::runner) fn settle(
        mut self,
        retired: &fastgate_diag::Result<Retire>,
    ) -> Result<(), String> {
        let Some(grant) = self.grant.take() else {
            return Ok(());
        };
        match retired {
            Ok(Retire::Clean | Retire::Killed) => grant.end(),
            Ok(Retire::Unknown) => Err(grant.keep("its call's processes could not be shown gone")),
            Err(why) => Err(grant.keep(&format!("its call could not be retired: {}", why.cause))),
        }
    }
}

/// A call that never started gives back what it was funded with.
impl Drop for Funded {
    fn drop(&mut self) {
        if let Some(grant) = self.grant.take() {
            // A failed return stops the run inside `end`, and this call has nothing left to say.
            let _ = grant.end();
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
    let Some((funding, allowance)) = funding.and_then(|f| Some((f, f.allowance?))) else {
        return Ok(Funded {
            jobs: funding.map(width),
            grant: None,
        });
    };
    let refused = |why: String| incomplete(ctx, why);
    let width = width(funding);
    let began = Instant::now();
    let turns = Turns::open(ctx.invocation_folder, allowance).map_err(refused)?;
    let mut line = turns.line(&funding.member, funding.place);
    let grant = loop {
        turns.waits("a build's turn").map_err(refused)?;
        if let Some(grant) = line.ready(width).map_err(refused)? {
            break grant;
        }
        if let Some(member) = lends {
            member.give_all();
        }
        fastgate_base::trace::record_poll_wakeup();
        clock::wait(TICK);
        remaining(ctx, deadline)?;
    };
    let waited = began.elapsed();
    if waited > WORTH_A_NOTE {
        ctx.launcher.note(&format!(
            "fastgate: waited {:.1} s for the run's other builds and their memory",
            waited.as_secs_f64()
        ));
    }
    Ok(Funded {
        jobs: grant.jobs(),
        grant: Some(grant),
    })
}
