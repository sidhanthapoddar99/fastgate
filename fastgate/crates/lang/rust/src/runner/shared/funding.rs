//! What one Cargo call of a target runs with when the run funds it beyond the target's own share.
//!
//! A group's one build runs as wide as the coordinator says. A build its output folder funds waits
//! for the folder's build lock in the run's own folder, so it is the only funded build of that
//! folder, then reads the folder's ledger and runs as wide as the threads no other target uses.
//! Before it reads, it marks its own target as using its threads, so no later build counts them
//! while the target's cases run on them. A target marks itself only while it holds the folder's
//! build lock, so a build that counted its threads as idle has ended before they run anything.
//!
//! A target of a group marks itself before it waits for its group's one build, and follows the
//! group, because its early cases may start on slots other targets lend while it waits. Only the
//! group's build counts a follower's threads, and a follower lends none of its own slots while it
//! follows, because that build may run compiler jobs on them. Before it waits, it waits until no
//! other build that may have counted its threads still runs.

use crate::builds::funded::Ledger;
use crate::jobs::{Funding, Ledgered};
use crate::runner::incomplete;
use crate::runner::pool::slots::Member;
use fastgate_base::fs::flock::FileLock;
use fastgate_run::contract::RunCtx;
use fastgate_run::process::Ended;
use std::time::Instant;

/// One Cargo call's share of what the run funds: the compiler jobs it may run beyond the target's
/// own share, and the lock that keeps it the only funded build of its output folder, held until
/// this is dropped.
pub(in crate::runner) struct Funded {
    jobs: Option<u32>,
    /// The mark that the folder's build is a group's, which goes before the build lock does.
    building: Option<FileLock>,
    held: Option<FileLock>,
}

impl Funded {
    /// A call on the target's own share alone.
    pub(in crate::runner) const fn own() -> Self {
        Self {
            jobs: None,
            building: None,
            held: None,
        }
    }

    /// The compiler jobs the call may run, when the run funds more than the target's own share.
    pub(in crate::runner) fn jobs(&self) -> Option<u32> {
        self.jobs
    }

    /// The variables the call runs with: none when the target's own share stands.
    pub(in crate::runner) fn env(&self) -> Vec<(String, String)> {
        self.jobs.map(crate::jobs::variable).into_iter().collect()
    }

    /// What still needs holding once the call ended as `end`. Cargo that exited by itself first
    /// waited for every compiler job it started, so the folder's next funded build may begin while
    /// this target's early cases still run. Cargo that was killed or ended by a signal may have
    /// left compiler jobs behind, so the lock stays until its tree is shown retired.
    pub(in crate::runner) fn after(self, end: &Ended) -> Option<Self> {
        (end.killed || end.exit.is_none()).then_some(self)
    }

    /// Keeps the folder's build lock until this worker ends, for a call whose tree was not shown
    /// retired: its compiler jobs may still run on the threads the lock funds.
    pub(in crate::runner) fn keep(self) {
        std::mem::forget(self.building);
        if let Some(held) = self.held {
            std::mem::forget(held);
        }
    }
}

/// What one Cargo call of the target runs with, as `funding` funds it, within any smaller job count
/// the target's own variables ask for. A call its output folder funds waits, until the target's
/// deadline, for the folder's build lock; the one build of group record `group` also counts the
/// threads of the targets that follow it. It is an error when the folder's ledger cannot be read
/// or the target cannot be marked in it, because the run's other builds would then count threads
/// the target's own work uses.
pub(in crate::runner) fn fund(
    ctx: &RunCtx<'_>,
    (funding, group): (Option<&Funding>, Option<&str>),
    member: &Member,
    deadline: Instant,
) -> fastgate_diag::Result<Funded> {
    match funding {
        None => Ok(Funded::own()),
        Some(Funding::Group(funded)) => Ok(Funded {
            jobs: Some(crate::jobs::within(*funded, &ctx.run.env)),
            building: None,
            held: None,
        }),
        Some(Funding::Folder(ledgered)) => {
            let ledger = ledger(ctx)?;
            let Some(held) = super::wait_for(ctx, &ledger.lock(), None, None, deadline)? else {
                return Err(incomplete(
                    ctx,
                    "the lock of the output folder's funded builds could not be opened",
                ));
            };
            let unusable = |why: String| {
                incomplete(
                    ctx,
                    format!("the output folder's ledger is not usable: {why}"),
                )
            };
            let building = group
                .map(|group| ledger.builds(group))
                .transpose()
                .map_err(unusable)?;
            mark_in(ctx, &ledger, ledgered, member)?;
            let idle = ledger.idle(&ledgered.member, group).map_err(unusable)?;
            let jobs = crate::jobs::pooled(idle, ledgered.memory);
            Ok(Funded {
                jobs: Some(crate::jobs::within(jobs, &ctx.run.env)),
                building,
                held: Some(held),
            })
        }
    }
}

/// Marks the target as using its threads from now until it leaves the run's case pool, when its
/// output folder funds its builds. Called once its build is done, before its own cases or listing
/// run on its threads. A target not marked yet first waits, until its deadline, for the folder's
/// build lock, because a build that runs now may count its threads.
pub(in crate::runner) fn mark(
    ctx: &RunCtx<'_>,
    funding: Option<&Funding>,
    member: &Member,
    deadline: Instant,
) -> fastgate_diag::Result<()> {
    let Some(Funding::Folder(ledgered)) = funding else {
        return Ok(());
    };
    if member.marked() {
        return Ok(());
    }
    let ledger = ledger(ctx)?;
    let Some(_held) = super::wait_for(ctx, &ledger.lock(), None, None, deadline)? else {
        return Err(incomplete(
            ctx,
            "the lock of the output folder's funded builds could not be opened",
        ));
    };
    mark_in(ctx, &ledger, ledgered, member)
}

/// Marks a target that is about to wait for group record `group`'s build as using its threads, and
/// as following that group, when its output folder funds its builds. Then waits, until its
/// deadline, until no build of the folder that may have counted its threads as idle still runs:
/// none runs, or the one that runs is the group's. The follow lasts until the returned lock drops.
pub(in crate::runner) fn follow(
    ctx: &RunCtx<'_>,
    funding: Option<&Funding>,
    member: &Member,
    group: &str,
    deadline: Instant,
) -> fastgate_diag::Result<Option<FileLock>> {
    let Some(Funding::Folder(ledgered)) = funding else {
        return Ok(None);
    };
    let ledger = ledger(ctx)?;
    mark_in(ctx, &ledger, ledgered, member)?;
    let follows = ledger.follows(&ledgered.member, group).map_err(|why| {
        incomplete(
            ctx,
            format!("could not follow the target's group in its output folder's ledger: {why}"),
        )
    })?;
    loop {
        match ledger.settled(group) {
            Some(true) => return Ok(Some(follows)),
            Some(false) => {}
            None => {
                return Err(incomplete(
                    ctx,
                    "whether a build of the output folder runs cannot be told",
                ));
            }
        }
        let wait = crate::runner::remaining(ctx, deadline)?;
        fastgate_base::trace::record_poll_wakeup();
        std::thread::sleep(super::POLL.min(wait));
    }
}

fn mark_in(
    ctx: &RunCtx<'_>,
    ledger: &Ledger,
    ledgered: &Ledgered,
    member: &Member,
) -> fastgate_diag::Result<()> {
    member
        .mark(|| ledger.using(&ledgered.member))
        .map_err(|why| {
            incomplete(
                ctx,
                format!("could not mark the target's threads as in use in its output folder's ledger: {why}"),
            )
        })
}

/// The ledger of the target's output folder, which the coordinator made in the run's own folder.
fn ledger(ctx: &RunCtx<'_>) -> fastgate_diag::Result<Ledger> {
    let found = crate::builds::group::output_folder(ctx.run)
        .ok_or_else(|| "the target writes no output folder".to_owned())
        .and_then(|key| Ledger::find(ctx.invocation_folder, &key));
    found.map_err(|why| {
        incomplete(
            ctx,
            format!("the output folder's ledger could not be opened: {why}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::Funded;
    use fastgate_run::process::Ended;

    fn ended(exit: Option<i32>, killed: bool) -> Ended {
        Ended {
            exit,
            signal: None,
            killed,
            wall: std::time::Duration::ZERO,
        }
    }

    /// Cargo that exited by itself waited for its compiler jobs, so the folder's lock goes at once;
    /// Cargo that was killed or ended by a signal keeps it until its tree is shown retired.
    #[test]
    fn the_folder_lock_outlives_only_a_cargo_that_did_not_exit_by_itself() {
        let funded = || Funded {
            jobs: Some(8),
            building: None,
            held: None,
        };
        assert!(funded().after(&ended(Some(0), false)).is_none());
        assert!(funded().after(&ended(Some(101), false)).is_none());
        assert!(funded().after(&ended(None, false)).is_some(), "a signal");
        assert!(funded().after(&ended(Some(0), true)).is_some(), "a kill");
        assert!(funded().after(&ended(None, true)).is_some());
    }
}
