//! What may start in one frozen selection. Queue handles identify submitted work.

use super::{StopReason, parts::Selection};
use crate::contract::Filter;
use fastgate_diag::{Diagnostic, codes::queue::COMMAND_NOT_RUN};
use fastgate_workspace::config::{
    JobId, RunGraph,
    build::graph::{Leaf, in_turn},
};
use std::collections::BTreeMap;
use std::time::Duration;

/// The terminal evidence a queue adapter may give the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// A verified pass and a retired tree.
    Passed,
    Filtered,
    /// A failed preparation prevents only its own consumers from running.
    Blocked,
    Failed(StopReason),
    NotRun,
    Stopped,
    /// The queue could not verify the evidence and still owns any uncertain resources.
    Unjudged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// A verified case failure, before the worker finishes reconciliation.
    CaseFailed,
    Finished(Completion),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ready,
    Submitted,
    Finished(Completion),
    NotRun(StopReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventError {
    UnknownJob,
    UnexpectedEvent,
}

enum Phase<H> {
    Pending,
    Submitted(H),
    CaseFailed(H),
    Finished(Completion),
}

enum Move<H> {
    /// A stored pass answers the job, so nothing of it starts.
    Reuse,
    Submit(H),
    SubmitFailed,
    Observe(H, Observation),
}

impl<H: Eq> Phase<H> {
    fn advance(&mut self, event: Move<H>) -> Result<(), EventError> {
        use Observation::{CaseFailed, Finished};
        let next = match (&*self, event) {
            (Self::Pending, Move::Reuse) => Self::Finished(Completion::Passed),
            (Self::Pending, Move::Submit(handle)) => Self::Submitted(handle),
            (Self::Pending, Move::SubmitFailed) => Self::Finished(Completion::Unjudged),
            (Self::Submitted(owned), Move::Observe(handle, CaseFailed)) if *owned == handle => {
                Self::CaseFailed(handle)
            }
            (Self::Submitted(owned), Move::Observe(handle, Finished(result)))
                if *owned == handle =>
            {
                Self::Finished(result)
            }
            (Self::CaseFailed(owned), Move::Observe(handle, Finished(result)))
                if *owned == handle
                    && !matches!(
                        result,
                        Completion::Passed
                            | Completion::Filtered
                            | Completion::Blocked
                            | Completion::NotRun
                    ) =>
            {
                Self::Finished(result)
            }
            _ => return Err(EventError::UnexpectedEvent),
        };
        *self = next;
        Ok(())
    }
}

enum Admission {
    Open,
    Closed { trigger: JobId, reason: StopReason },
}

/// A session with one staging directory can only run one nonempty prepare recipe.
pub fn verify_serial_recipe(
    graph: &RunGraph,
    targets: &[String],
    part: Option<&str>,
    filter: Option<&Filter>,
) -> fastgate_diag::Result<()> {
    let mut recipes = recipes(graph, targets, part, filter);
    let Some(first) = recipes.next() else {
        return Ok(());
    };
    let Some(other) = recipes.find(|leaf| leaf.prepares != first.prepares) else {
        return Ok(());
    };
    let name = |id: &JobId| match id.names() {
        (target, None) => target.to_owned(),
        (parent, Some(name)) => format!("{parent}::{name}"),
    };
    Err(Diagnostic::error(
        &COMMAND_NOT_RUN,
        format!(
            "one serial lease cannot preserve these prepare recipes: `{}` needs [{}] and `{}` needs [{}]",
            name(&first.id),
            first.prepares.join(", "),
            name(&other.id),
            other.prepares.join(", "),
        ),
    ).into())
}

/// Every prepare step the selection needs, once: job by job, and by name within one job.
pub fn steps<'a>(
    graph: &'a RunGraph,
    targets: &'a [String],
    filter: Option<&Filter>,
) -> Vec<&'a str> {
    let mut steps = Vec::new();
    for leaf in recipes(graph, targets, None, filter) {
        let mut names: Vec<_> = leaf.prepares.iter().map(String::as_str).collect();
        names.retain(|name| !steps.contains(name));
        names.sort_unstable();
        steps.extend(names);
    }
    steps
}

/// The selected leaves that need a prepare step.
fn recipes<'a>(
    graph: &'a RunGraph,
    targets: &'a [String],
    part: Option<&str>,
    filter: Option<&Filter>,
) -> impl Iterator<Item = &'a Leaf> {
    targets
        .iter()
        .filter_map(|target| graph.leaves(target))
        .flat_map(move |leaves| selected_leaves(leaves, part, filter))
        .filter(|leaf| !leaf.prepares.is_empty())
}

fn selected_leaves<'a>(
    leaves: &'a [Leaf],
    part: Option<&str>,
    filter: Option<&Filter>,
) -> impl Iterator<Item = &'a Leaf> {
    leaves.iter().filter(move |leaf| match &leaf.id {
        JobId::Part { name, .. } => {
            part.is_none_or(|part| part == name)
                && !matches!(Selection::for_part(name, filter), Selection::Excluded)
        }
        _ => true,
    })
}

/// Owns the selected jobs and fail-fast policy. The queue owns resource admission.
pub struct Graph<H> {
    jobs: BTreeMap<JobId, Phase<H>>,
    /// Each job stands behind those it comes after.
    order: Vec<JobId>,
    /// The jobs that end before the tests of another one start, by that one.
    after: BTreeMap<JobId, Vec<JobId>>,
    admission: Admission,
    fail_fast: bool,
}

impl<H: Eq> Graph<H> {
    /// Select executable leaves before deciding which preparation they share.
    /// An unknown executable target is returned by name.
    pub fn select(
        graph: &RunGraph,
        targets: &[String],
        filter: Option<&Filter>,
        fail_fast: bool,
    ) -> Result<Self, String> {
        let mut jobs = BTreeMap::new();
        let mut order = Vec::new();
        for target in targets {
            let leaves = graph.leaves(target).ok_or_else(|| target.clone())?;
            for leaf in selected_leaves(leaves, None, filter) {
                if jobs.insert(leaf.id.clone(), Phase::Pending).is_none() {
                    order.push(leaf.id.clone());
                }
            }
        }
        let earlier = |id| graph.earlier(id, &order).cloned().collect::<Vec<_>>();
        let after = order.iter().map(|id| (id.clone(), earlier(id)));
        let after: BTreeMap<_, _> = after.filter(|(_, first)| !first.is_empty()).collect();
        let order = in_turn(order, |one, other| {
            after.get(one).is_some_and(|first| first.contains(other))
        });
        Ok(Self {
            jobs,
            order,
            after,
            admission: Admission::Open,
            fail_fast,
        })
    }

    /// Share a staging directory only among ready leaves with the same ordered recipe.
    /// A worker with no peers can run its own steps after its final cache lookup.
    pub fn common_recipe<'a>(
        &self,
        graph: &'a RunGraph,
        targets: &'a [String],
        filter: Option<&Filter>,
    ) -> Option<&'a [String]> {
        let mut pending = recipes(graph, targets, None, filter)
            .filter(|leaf| self.state(&leaf.id) == Some(State::Ready));
        let first = &pending.next()?.prepares;
        let next = pending.next()?;
        (next.prepares == *first && pending.all(|leaf| leaf.prepares == *first)).then_some(first)
    }

    /// Use the same order when choosing widths and when publishing each
    /// admitted wave. Preserve selection order for ties and untimed leaves.
    /// A job takes as long as all that waits for it too, so it never falls behind that.
    pub fn longest_first(&mut self, wall: impl Fn(&JobId) -> Option<Duration>) {
        let mut times = BTreeMap::new();
        for id in self.order.iter().rev() {
            let later = self.after.iter().filter(|(_, first)| first.contains(id));
            let later = later.filter_map(|(later, _)| *times.get(later)?).max();
            let time = match (wall(id), later) {
                (None, None) => None,
                (own, later) => Some(own.unwrap_or_default() + later.unwrap_or_default()),
            };
            times.insert(id.clone(), time);
        }
        self.order.sort_by_key(|id| std::cmp::Reverse(times[id]));
    }

    fn earlier(&self, id: &JobId) -> impl Iterator<Item = Option<State>> {
        let first = self.after.get(id).into_iter().flatten();
        first.map(|first| self.state(first))
    }

    /// Whether the tests of the job may not start yet: one that it comes after has not ended. A
    /// job that never starts holds back nobody.
    pub fn waits(&self, id: &JobId) -> bool {
        self.earlier(id)
            .any(|first| matches!(first, Some(State::Ready | State::Submitted)))
    }

    /// Whether all that the job comes after has at least started. Only then may the job itself start
    /// ahead of its tests, because it could otherwise hold what one of those needs.
    pub fn may_prepare(&self, id: &JobId) -> bool {
        self.earlier(id).all(|first| first != Some(State::Ready))
    }

    pub fn nodes(&self) -> impl Iterator<Item = &JobId> {
        self.order.iter()
    }

    pub fn state(&self, id: &JobId) -> Option<State> {
        Some(match (self.jobs.get(id)?, &self.admission) {
            (Phase::Pending, Admission::Closed { reason, .. }) => State::NotRun(*reason),
            (Phase::Pending, Admission::Open) => State::Ready,
            (Phase::Submitted(_) | Phase::CaseFailed(_), _) => State::Submitted,
            (Phase::Finished(result), _) => State::Finished(*result),
        })
    }

    /// Finishes a ready job as passed by a stored pass. Its own worker would have run its prepare
    /// steps, so a step that only such jobs need never starts.
    pub fn reuse(&mut self, id: &JobId) -> Result<(), EventError> {
        let phase = self.jobs.get_mut(id).ok_or(EventError::UnknownJob)?;
        if matches!(self.admission, Admission::Closed { .. }) {
            return Err(EventError::UnexpectedEvent);
        }
        phase.advance(Move::Reuse)
    }

    /// Publish every ready job that `eligible` lets through. Submission returns an exact handle
    /// before waiting for a grant. On a submit error, the caller must close its queue invocation to
    /// settle outstanding jobs.
    pub fn submit_ready_where<E>(
        &mut self,
        eligible: impl Fn(&JobId) -> bool,
        mut submit: impl FnMut(&JobId) -> Result<H, E>,
    ) -> Result<(), (JobId, E)> {
        let ready: Vec<_> = self
            .nodes()
            .filter(|id| eligible(id) && self.state(id) == Some(State::Ready))
            .cloned()
            .collect();
        for id in ready {
            let handle = submit(&id).map_err(|error| (id.clone(), error))?;
            self.jobs
                .get_mut(&id)
                .expect("a selected job")
                .advance(Move::Submit(handle))
                .expect("a ready job is pending");
        }
        Ok(())
    }

    /// Stop after reconciling a failed submission with the queue's invocation fence.
    pub fn reject_submission(&mut self, id: &JobId) -> Result<(), EventError> {
        let phase = self.jobs.get_mut(id).ok_or(EventError::UnknownJob)?;
        phase.advance(Move::SubmitFailed)?;
        self.stop(id, StopReason::CouldNotRun);
        Ok(())
    }

    /// An accepted failure can request a queue close at the exact observed registration.
    /// Only the first such request is returned.
    pub fn observe(
        &mut self,
        id: &JobId,
        handle: H,
        event: Observation,
    ) -> Result<Option<StopReason>, EventError> {
        let phase = self.jobs.get_mut(id).ok_or(EventError::UnknownJob)?;
        phase.advance(Move::Observe(handle, event))?;
        let failure = match event {
            Observation::CaseFailed => Some(StopReason::CaseFailure),
            Observation::Finished(Completion::Failed(reason)) => Some(reason),
            // A case that ran out of time on an over-full machine says nothing about the others.
            Observation::Finished(Completion::Unjudged) if !self.fail_fast => None,
            Observation::Finished(
                Completion::Stopped | Completion::NotRun | Completion::Unjudged,
            ) => Some(StopReason::CouldNotRun),
            Observation::Finished(
                Completion::Passed | Completion::Filtered | Completion::Blocked,
            ) => None,
        };
        Ok(failure.and_then(|reason| self.stop(id, reason)))
    }

    pub fn stopped(&self) -> Option<(&JobId, StopReason)> {
        match &self.admission {
            Admission::Open => None,
            Admission::Closed { trigger, reason } => Some((trigger, *reason)),
        }
    }

    fn stop(&mut self, id: &JobId, reason: StopReason) -> Option<StopReason> {
        if matches!(self.admission, Admission::Open)
            && (self.fail_fast || reason != StopReason::CaseFailure)
        {
            self.admission = Admission::Closed {
                trigger: id.clone(),
                reason,
            };
            Some(reason)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
