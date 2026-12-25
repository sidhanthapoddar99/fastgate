//! A Cargo call's turn among the builds of its run, and the memory its compilers may take.
//!
//! The call waits until no other build of the run goes on and the memory of its jobs is free. It
//! holds both until its processes are shown gone, and so does a doctest call with the test slots it
//! gets in the same grant. While it holds them it waits for no lock, no test slot and no more
//! memory: a target takes its group's record before the turn, and gives the turn back before it
//! takes the lock of an output folder's retries. If its processes cannot be shown gone the target ends at once, so the run can settle it.

use crate::builds::turn::{in_line, open};
use crate::jobs::Funding;
use crate::jobserver;
use crate::runner::{clock, incomplete, remaining};
use fastgate_exec::process::Retire;
use fastgate_queue::run_table::{Grant, Place};
use fastgate_run::contract::RunCtx;
use fastgate_run::process::{CompilerJobs, Opening};
use fastgate_schedule::run_table::Grows;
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
    /// What starts right before the call, so that its jobs can change while it runs.
    opening: Option<Opening>,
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
    fn of(jobs: Option<u32>, grant: Option<Grant>, opening: Option<Opening>) -> Self {
        Self {
            opening,
            jobs,
            grant,
            launched: false,
        }
    }

    /// A call of one compiler job on the memory of `grant`, which is no build's turn.
    pub(in crate::runner) fn one_job(grant: Option<Grant>) -> Self {
        Self::of(Some(1), grant, None)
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

    pub(in crate::runner) fn opening(&self) -> Option<&Opening> {
        self.opening.as_ref()
    }

    /// Gives all of it back once the call's processes are gone, as `retired` says, and gives the jobs
    /// that the call had. Otherwise they may still run, so it stays held, however the call itself
    /// ended, and the error says why.
    pub(in crate::runner) fn settle(
        mut self,
        retired: &fastgate_diag::Result<Retire>,
    ) -> Result<Option<CompilerJobs>, String> {
        let had = |most| {
            let jobs = |start| CompilerJobs { start, most };
            self.jobs.map(jobs)
        };
        let Some(grant) = self.grant.take() else {
            return Ok(had(self.jobs.unwrap_or_default()));
        };
        match retired {
            Ok(Retire::Clean | Retire::Killed) => grant.end_build().map(had),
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

/// Where the table of the run lies that `ctx` works for.
pub(in crate::runner) fn place<'c>(ctx: &'c RunCtx<'_>) -> Place<'c> {
    Place {
        run: ctx.invocation_folder,
        memory: ctx.scratch.memory(),
    }
}

/// The target waits for another one's build, so no build of the run gives way to it meanwhile.
pub(super) fn quiet(ctx: &RunCtx<'_>, funding: &Funding) {
    if let Some(allowance) = funding.allowance
        && let Ok(turns) = open(place(ctx), allowance, funding.width)
    {
        turns.quiet(&funding.member);
    }
}

/// What starts right before the call of `grant`, so that its jobs can change while it runs, when that
/// `leads` to Cargo. Without it the build keeps its jobs, and the table charges it for no others.
fn opened(
    grant: &mut Grant,
    leads: impl FnOnce(&Opening) -> bool,
) -> Result<Option<Opening>, String> {
    let Some((pipe, start)) = grant.tokens().zip(grant.jobs()) else {
        return Ok(None);
    };
    let opening = jobserver::opening(pipe, start).filter(leads);
    if opening.is_none() {
        grant.keeps_its_jobs()?;
    }
    Ok(opening)
}

/// What is known of a build's jobs before it starts.
fn grows(ctx: &RunCtx<'_>) -> Grows {
    let env = || ctx.launcher.launch_env().whole(std::env::vars_os());
    match ctx.leads_back.told() {
        Some(true) if env().is_some_and(|env| jobserver::takes_tokens(&env)) => Grows::Surely,
        Some(false) => Grows::No,
        Some(true) | None => Grows::Perhaps,
    }
}

/// Waits for the run's turn, the memory for a call of up to `width` jobs and `slots` test slots, for
/// the doctests the call runs itself. Meanwhile the target's clock stands still. The call starts with
/// `extra_env` besides the target's own variables.
pub(in crate::runner) fn fund(
    ctx: &RunCtx<'_>,
    funding: Option<&Funding>,
    (width, slots): (impl FnOnce(&Funding) -> u32, u32),
    extra_env: &[(String, String)],
    deadline: Instant,
) -> fastgate_diag::Result<Funded> {
    let Some((funding, allowance)) = funding.and_then(|f| Some((f, f.allowance?))) else {
        return Ok(Funded::of(funding.map(width), None, None));
    };
    let refused = |why: String| incomplete(ctx, why);
    let width = width(funding);
    let began = Instant::now();
    let turns = open(place(ctx), allowance, funding.width).map_err(refused)?;
    let mut line = in_line(&turns, &funding.member, funding.place)
        .alone(funding.alone)
        .growing(grows(ctx));
    let mut grant = loop {
        turns.waits("a build's turn").map_err(refused)?;
        if let Some(grant) = line.ready(width, slots).map_err(refused)? {
            break grant;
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
    // Only a build that can still get jobs pays for a start of the `wrap`.
    let narrow = grant.jobs() < Some(width);
    let asks = |opening: &Opening| narrow && ctx.leads_back.ask(ctx.launcher, extra_env, opening);
    let leads = |opening: &Opening| ctx.leads_back.told().unwrap_or_else(|| asks(opening));
    match opened(&mut grant, leads) {
        Ok(opening) => Ok(Funded::of(grant.jobs(), Some(grant), opening)),
        Err(why) => {
            let _ = grant.end();
            Err(refused(why))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::fs::claimed::Claimed;
    use fastgate_schedule::run_table::{Allowance, Next, Takes};

    const GIB: u64 = 1 << 30;
    const ANY: Next = Next::Case {
        failed: false,
        takes: Takes::Unknown,
    };

    /// A build whose pipe cannot be named in the words of a command keeps the job that it starts with,
    /// so the run counts no others for it once it gets wider.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_build_that_cannot_be_told_of_jobs_is_charged_for_no_more() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::tempdir().expect("a folder");
        let allowance = Allowance {
            memory: 64 * GIB,
            most: None,
        };
        for (name, leads, threads) in [
            (&b"run"[..], true, 8),
            (b"run-\xff", true, 1),
            (b"away", false, 1),
        ] {
            let folder = dir.path().join(std::ffi::OsStr::from_bytes(name));
            let run = Claimed::claim(&folder).expect("the run's folder");
            let place = Place {
                run: &run,
                memory: None,
            };
            let turns = open(place, allowance, 1).expect("the table");
            let mut line = in_line(&turns, "a", 0);
            let mut grant = line.ready(8, 0).unwrap().expect("the turn");
            assert_eq!((grant.jobs(), grant.tokens().is_some()), (Some(1), true));
            let opening = opened(&mut grant, |_| leads).unwrap();
            assert_eq!(opening.is_some(), threads > 1, "{folder:?}");
            assert_eq!(turns.width(Some(8)), Ok(threads), "{folder:?}");
            assert_eq!(grant.end_build(), Ok(threads));
        }
    }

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
        let place = Place {
            run: &run,
            memory: None,
        };
        let turns = open(place, allowance, 8).expect("the table");
        drop(Funded::one_job(
            turns.launch(("a", 0), ANY, (GIB, None)).unwrap(),
        ));
        let all = turns
            .launch(("b", 1), ANY, (4 * GIB, None))
            .unwrap()
            .expect("all of it came back");
        all.end().unwrap();
        let mut call = Funded::one_job(turns.launch(("a", 0), ANY, (GIB, None)).unwrap());
        call.launching();
        let hook = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _call = call;
            panic!("the exit hook failed");
        }));
        assert!(hook.is_err());
        let why = turns
            .launch(("b", 1), ANY, (GIB, None))
            .expect_err("nothing of the run starts");
        assert!(why.contains("dropped without proof"), "{why}");
    }
}
