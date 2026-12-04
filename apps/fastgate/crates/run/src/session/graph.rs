//! Dependency readiness for one frozen selection. Queue handles identify submitted work.

use super::{StopReason, parts::Selection};
use crate::contract::Filter;
use fastgate_config::{JobId, RunGraph, build::graph::Leaf};
use fastgate_diag::{Diagnostic, codes::queue::COMMAND_NOT_RUN};
use std::collections::{BTreeMap, BTreeSet};

/// The terminal evidence a queue adapter may give the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// A verified pass, retired tree and verified publication of any required outputs.
    Passed,
    Filtered,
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
pub enum State<'a> {
    Waiting,
    Ready,
    Submitted,
    Finished(Completion),
    Blocked(&'a JobId),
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
    Submit(H),
    SubmitFailed,
    Retry(H),
    Observe(H, Observation),
}

impl<H: Eq> Phase<H> {
    fn advance(&mut self, event: Move<H>) -> Result<(), EventError> {
        use Observation::{CaseFailed, Finished};
        let next = match (&*self, event) {
            (Self::Pending, Move::Submit(handle)) => Self::Submitted(handle),
            (Self::Pending, Move::SubmitFailed) => Self::Finished(Completion::Unjudged),
            (Self::Submitted(owned), Move::Retry(handle)) if *owned == handle => Self::Pending,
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
                        Completion::Passed | Completion::Filtered | Completion::NotRun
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

struct Node<H> {
    needs: BTreeSet<JobId>,
    phase: Phase<H>,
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
    let mut recipes = targets
        .iter()
        .filter_map(|target| graph.leaves(target))
        .flat_map(|leaves| selected_leaves(leaves, part, filter))
        .filter(|leaf| !leaf.prepares.is_empty());
    let Some(first) = recipes.next() else {
        return Ok(());
    };
    let Some(other) = recipes.find(|leaf| leaf.prepares != first.prepares) else {
        return Ok(());
    };
    let name = |id: &JobId| match id {
        JobId::Target(target) => target.clone(),
        JobId::Part { parent, name } => format!("{parent}::{name}"),
        _ => unreachable!("a configured leaf"),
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

/// Owns the selected dependency graph and fail-fast policy. The queue owns resource admission.
pub struct Graph<H> {
    jobs: BTreeMap<JobId, Node<H>>,
    order: Vec<JobId>,
    admission: Admission,
    fail_fast: bool,
}

impl<H: Eq> Graph<H> {
    /// Select the executable leaves and share each named preparation job across the selection.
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
                for step in &leaf.needs {
                    jobs.entry(step.clone()).or_insert_with(|| {
                        order.push(step.clone());
                        Node {
                            needs: BTreeSet::new(),
                            phase: Phase::Pending,
                        }
                    });
                }
                if !jobs.contains_key(&leaf.id) {
                    order.push(leaf.id.clone());
                }
                jobs.insert(
                    leaf.id.clone(),
                    Node {
                        needs: leaf.needs.clone(),
                        phase: Phase::Pending,
                    },
                );
            }
        }
        Ok(Self {
            jobs,
            order,
            admission: Admission::Open,
            fail_fast,
        })
    }

    /// Replace prepare steps with the producer of each leaf's exact generation.
    pub fn group_prepares(
        &mut self,
        groups: &BTreeMap<JobId, BTreeSet<JobId>>,
    ) -> Result<(), EventError> {
        let mut assigned = BTreeMap::new();
        for (producer, readers) in groups {
            if !matches!(producer, JobId::Prepare(_)) || readers.is_empty() {
                return Err(EventError::UnexpectedEvent);
            }
            for reader in readers {
                if assigned.insert(reader, producer).is_some() {
                    return Err(EventError::UnexpectedEvent);
                }
            }
        }
        if self.jobs.iter().any(|(id, node)| {
            !matches!(node.phase, Phase::Pending)
                || matches!(id, JobId::Prepare(_))
                || node.needs.is_empty() == assigned.contains_key(id)
        }) || assigned.keys().any(|id| !self.jobs.contains_key(*id))
        {
            return Err(EventError::UnexpectedEvent);
        }
        self.order.retain(|id| !matches!(id, JobId::Step(_)));
        self.jobs.retain(|id, _| !matches!(id, JobId::Step(_)));
        for (reader, producer) in assigned {
            self.jobs.get_mut(reader).expect("a selected reader").needs = [producer.clone()].into();
        }
        self.order.splice(0..0, groups.keys().cloned());
        for producer in groups.keys() {
            self.jobs.insert(
                producer.clone(),
                Node {
                    needs: BTreeSet::new(),
                    phase: Phase::Pending,
                },
            );
        }
        Ok(())
    }

    pub fn nodes(&self) -> impl Iterator<Item = &JobId> {
        self.order.iter()
    }

    /// Leave each leaf's prepare commands to its own worker.
    pub fn prepare_in_leaves(&mut self) -> Result<(), EventError> {
        if self.jobs.keys().any(|id| matches!(id, JobId::Prepare(_)))
            || self
                .jobs
                .values()
                .any(|node| !matches!(node.phase, Phase::Pending))
        {
            return Err(EventError::UnexpectedEvent);
        }
        let leaf = |id: &JobId| !matches!(id, JobId::Step(_));
        self.order.retain(leaf);
        self.jobs.retain(|id, node| {
            node.needs.retain(leaf);
            leaf(id)
        });
        Ok(())
    }

    pub fn state(&self, id: &JobId) -> Option<State<'_>> {
        let node = self.jobs.get(id)?;
        Some(match node.phase {
            Phase::Pending => self.pending(node),
            Phase::Submitted(_) | Phase::CaseFailed(_) => State::Submitted,
            Phase::Finished(result) => State::Finished(result),
        })
    }

    fn pending<'a>(&'a self, node: &'a Node<H>) -> State<'a> {
        let mut ready = true;
        for need in &node.needs {
            match self.jobs[need].phase {
                Phase::Finished(Completion::Passed) => {}
                Phase::Finished(_) | Phase::CaseFailed(_) => return State::Blocked(need),
                _ => ready = false,
            }
        }
        match self.admission {
            Admission::Closed { reason, .. } => State::NotRun(reason),
            Admission::Open if ready => State::Ready,
            Admission::Open => State::Waiting,
        }
    }

    /// Publish every ready node. Submission returns an exact handle before waiting for a grant.
    /// On a submit error, the caller must close its queue invocation to settle outstanding jobs.
    pub fn submit_ready<E>(
        &mut self,
        submit: impl FnMut(&JobId) -> Result<H, E>,
    ) -> Result<(), (JobId, E)> {
        self.submit_ready_where(|_| true, submit)
    }

    /// Also apply a dispatch gate before publishing any queue registration.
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
                .phase
                .advance(Move::Submit(handle))
                .expect("a ready job is pending");
        }
        Ok(())
    }

    /// Stop after reconciling a failed submission with the queue's invocation fence.
    pub fn reject_submission(&mut self, id: &JobId) -> Result<(), EventError> {
        let node = self.jobs.get_mut(id).ok_or(EventError::UnknownJob)?;
        node.phase.advance(Move::SubmitFailed)?;
        self.stop(id, StopReason::CouldNotRun);
        Ok(())
    }

    /// After exact retirement, admit a new attempt with a new handle through normal publication.
    pub fn retry_retired(&mut self, id: &JobId, handle: H) -> Result<(), EventError> {
        if !matches!(self.admission, Admission::Open) {
            return Err(EventError::UnexpectedEvent);
        }
        let node = self.jobs.get_mut(id).ok_or(EventError::UnknownJob)?;
        node.phase.advance(Move::Retry(handle))
    }

    /// A verified cached pass can complete a ready node without a queue ticket.
    pub fn reuse_ready(&mut self, id: &JobId) -> Result<(), EventError> {
        match self.state(id) {
            Some(State::Ready) => {
                self.jobs.get_mut(id).expect("a ready node").phase =
                    Phase::Finished(Completion::Passed);
                Ok(())
            }
            Some(_) => Err(EventError::UnexpectedEvent),
            None => Err(EventError::UnknownJob),
        }
    }

    /// An accepted failure can request a queue close at the exact observed registration.
    /// Only the first such request is returned.
    pub fn observe(
        &mut self,
        id: &JobId,
        handle: H,
        event: Observation,
    ) -> Result<Option<StopReason>, EventError> {
        let node = self.jobs.get_mut(id).ok_or(EventError::UnknownJob)?;
        node.phase.advance(Move::Observe(handle, event))?;
        let failure = match event {
            Observation::CaseFailed => Some(StopReason::CaseFailure),
            Observation::Finished(Completion::Failed(reason)) => Some(reason),
            Observation::Finished(
                Completion::Stopped | Completion::NotRun | Completion::Unjudged,
            ) => Some(StopReason::CouldNotRun),
            Observation::Finished(Completion::Passed | Completion::Filtered) => None,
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
