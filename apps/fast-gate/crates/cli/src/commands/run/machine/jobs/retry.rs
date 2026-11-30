//! Replace one retired learned attempt with one capped cold attempt of the same leaf.

use super::{
    Active, Driver, Ended, Failure, JobMemory, Leaf, LogDirectory, Prepared, RunId, TargetJob,
};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::jobs::lifecycle::Verdict;
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum Attempt {
    Initial,
    ColdAt(Instant),
}

pub(super) struct Retry {
    plan: TargetJob,
    deadline: Instant,
    threads: u32,
    pub(super) warning: Diagnostic,
}

pub(super) enum AttemptEnd {
    Settled(Box<Leaf>),
    Retry(Box<Retry>),
}

impl Driver<'_, '_> {
    pub(super) fn register_retry(
        &self,
        mut retry: Retry,
    ) -> Result<(super::super::Request, Prepared), Failure> {
        // A stopped attempt can leave its target folder and logs in the invocation directory.
        retry.plan.logs = LogDirectory::Private;
        self.register(
            retry.plan,
            RunId::generate(),
            retry.threads,
            Attempt::ColdAt(retry.deadline),
            vec![retry.warning],
        )
    }

    pub(super) fn finish_attempt(&self, active: Box<Active>) -> Result<AttemptEnd, Failure> {
        let policy = active.prepared.plan.memory;
        let plan = active.prepared.plan.clone();
        let deadline = active.prepared.deadline;
        let grant = active.job.grant().grant;
        let leaf = self.retire(active)?;
        if policy == JobMemory::Learned
            && let Ended::MemoryLimit(why) = &leaf.retired.finished().ended
            && !leaf.interrupted
            && Instant::now() < deadline
        {
            let warning = Diagnostic::warning(
                &code::COMMAND_NOT_RUN,
                format!(
                    "{} exceeded its learned memory grant of {}: {why}; retrying once at the cold grant",
                    plan.target,
                    fast_gate_queue::bytes(grant.memory),
                ),
            );
            let verdict = Verdict::Unjudged(why.clone());
            leaf.retired.finish(verdict)?;
            return Ok(AttemptEnd::Retry(Box::new(Retry {
                plan,
                deadline,
                threads: grant.threads,
                warning,
            })));
        }
        Ok(AttemptEnd::Settled(Box::new(leaf)))
    }
}
