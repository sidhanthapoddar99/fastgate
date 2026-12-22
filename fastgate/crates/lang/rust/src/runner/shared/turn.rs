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
    /// Set once the call may have started a process, after which only [`Funded::settle`] gives
    /// the grant back.
    launched: bool,
}

/// The jobs of a build: the run's whole width, or fewer when the target's own variables ask for
/// fewer.
pub(in crate::runner) fn whole_run(ctx: &RunCtx<'_>) -> impl FnOnce(&Funding) -> u32 {
    |funding| crate::jobs::within(funding.width, &ctx.run.env)
}

impl Funded {
    /// A call that no other build of the run goes on beside.
    pub(in crate::runner) fn own() -> Self {
        Self::of(None, None)
    }

    fn of(jobs: Option<u32>, grant: Option<Grant>) -> Self {
        Self {
            jobs,
            grant,
            launched: false,
        }
    }

    /// A call of one compiler job on the memory of `grant`, which is no build's turn.
    pub(in crate::runner) fn one_job(grant: Option<Grant>) -> Self {
        Self::of(Some(1), grant)
    }

    /// The call is about to start its processes. From now on a drop, also in a panic, leaves the
    /// grant charged and stops the run, because nothing shows that they are gone.
    pub(in crate::runner) fn launching(&mut self) {
        self.launched = true;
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

/// A call that never started gives back what it was funded with. One that may have started leaves
/// it to the grant's own drop, which keeps it charged.
impl Drop for Funded {
    fn drop(&mut self) {
        if let Some(grant) = self.grant.take()
            && !self.launched
        {
            // A failed return stops the run inside `end`, and this call has nothing left to say.
            let _ = grant.end();
        }
    }
}

/// The target waits for another one's build, so no build of the run gives way to it meanwhile.
pub(super) fn quiet(ctx: &RunCtx<'_>, funding: &Funding) {
    if let Some(allowance) = funding.allowance
        && let Ok(turns) = Turns::open(ctx.invocation_folder, allowance)
    {
        turns.quiet(&funding.member);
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
        return Ok(Funded::of(funding.map(width), None));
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
    Ok(Funded::of(grant.jobs(), Some(grant)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::fs::claimed::Claimed;
    use fastgate_run::machine::Allowance;

    const GIB: u64 = 1 << 30;

    /// A call that never started gives its memory back. One dropped after its launch, here in a
    /// panic of its exit hook, keeps it and stops the run, because nothing shows its processes
    /// gone.
    #[test]
    fn a_call_dropped_after_its_launch_keeps_its_memory() {
        let dir = tempfile::tempdir().expect("a folder");
        let run = Claimed::claim(&dir.path().join("run")).expect("the run's folder");
        let allowance = Allowance {
            memory: 4 * GIB,
            most: None,
        };
        let turns = Turns::open(&run, allowance).expect("the table");
        drop(Funded::one_job(turns.launch("a", GIB).unwrap()));
        let all = turns
            .launch("b", 4 * GIB)
            .unwrap()
            .expect("all of it came back");
        all.end().unwrap();
        let mut call = Funded::one_job(turns.launch("a", GIB).unwrap());
        call.launching();
        let hook = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _call = call;
            panic!("the exit hook failed");
        }));
        assert!(hook.is_err());
        let why = turns
            .launch("b", GIB)
            .expect_err("nothing of the run starts");
        assert!(why.contains("dropped without proof"), "{why}");
    }
}
