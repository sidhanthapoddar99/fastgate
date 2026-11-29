//! The run's phases and the evidence of work left after the first failure.

use crate::CaseId;
use crate::verdict::CaseStatus;
use serde::Serialize;

/// What a stopped run can say about its first failure and the remaining selection.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Stopped {
    pub target: String,
    #[serde(skip)]
    pub target_completion: TargetCompletion,
    pub first_case: Option<CaseId>,
    pub neighbourhood: Vec<CaseOutcome>,
    /// None means the stopped target's full selection could not be verified.
    pub not_run: Option<Vec<CaseId>>,
    /// Their case counts are unknown because these targets were never started.
    pub untouched_targets: Vec<String>,
}

/// Whether the primary pass completed its selection when the run stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetCompletion {
    Complete,
    Stopped,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct CaseOutcome {
    pub case: CaseId,
    pub status: CaseStatus,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Running,
    Stopping,
    Drained,
    Reconciled(NativeStop),
    Around(Stopped),
    Done(Option<Stopped>),
}

/// What the native scheduler can identify after its stopped run drained.
#[derive(Debug, PartialEq, Eq)]
pub struct NativeStop {
    pub(crate) first: Option<CaseId>,
    pub(crate) remaining: Option<Vec<CaseId>>,
}

pub(crate) enum Move {
    Failure,
    Drained,
    Reconciled(NativeStop),
    Investigate(Stopped),
    Finished(Vec<String>),
}

impl Phase {
    pub(crate) fn advance(&mut self, event: Move) {
        *self = match (std::mem::take(self), event) {
            (Self::Running, Move::Failure) => Self::Stopping,
            (Self::Stopping, Move::Drained) => Self::Drained,
            (Self::Drained, Move::Reconciled(stop)) => Self::Reconciled(stop),
            (Self::Running | Self::Stopping | Self::Reconciled(_), Move::Investigate(stop)) => {
                Self::Around(stop)
            }
            (Self::Around(mut stop), Move::Finished(untouched)) => {
                stop.untouched_targets = untouched;
                Self::Done(Some(stop))
            }
            (Self::Running, Move::Finished(_)) => Self::Done(None),
            _ => unreachable!("invalid fail-fast phase transition"),
        };
    }
}

pub(super) fn neighbours<'a>(
    first: &CaseId,
    remaining: impl IntoIterator<Item = &'a CaseId>,
) -> Vec<CaseId> {
    fn module(id: &CaseId) -> &str {
        id.name().rsplit_once("::").map_or("", |(module, _)| module)
    }
    remaining
        .into_iter()
        .filter(|id| id.group() == first.group() && module(id) == module(first))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stopped() -> Stopped {
        Stopped {
            target: "rust".into(),
            target_completion: TargetCompletion::Stopped,
            first_case: Some(CaseId("bin tree::one".into())),
            neighbourhood: Vec::new(),
            not_run: Some(Vec::new()),
            untouched_targets: Vec::new(),
        }
    }

    #[test]
    fn native_failure_stops_admission() {
        let mut phase = Phase::Running;
        phase.advance(Move::Failure);
        assert_eq!(phase, Phase::Stopping);
    }

    #[test]
    fn the_producer_drains_after_stopping() {
        let mut phase = Phase::Stopping;
        phase.advance(Move::Drained);
        assert_eq!(phase, Phase::Drained);
    }

    #[test]
    fn reconcile_carries_native_stop_evidence_after_drain() {
        let mut phase = Phase::Drained;
        phase.advance(Move::Reconciled(native()));
        assert_eq!(phase, Phase::Reconciled(native()));
    }

    fn native() -> NativeStop {
        NativeStop {
            first: stopped().first_case,
            remaining: Some(Vec::new()),
        }
    }

    #[test]
    #[should_panic(expected = "invalid fail-fast phase transition")]
    fn a_native_stop_cannot_reconcile_before_draining() {
        Phase::Stopping.advance(Move::Reconciled(native()));
    }

    #[test]
    fn investigation_starts_from_reconciled_evidence() {
        let mut phase = Phase::Reconciled(native());
        phase.advance(Move::Investigate(stopped()));
        assert_eq!(phase, Phase::Around(stopped()));
    }

    #[test]
    fn a_failure_judged_after_the_target_finishes_goes_to_investigation() {
        let mut phase = Phase::Running;
        phase.advance(Move::Investigate(stopped()));
        assert_eq!(phase, Phase::Around(stopped()));
    }

    #[test]
    fn an_unverified_native_stop_keeps_its_incomplete_evidence() {
        let mut phase = Phase::Stopping;
        let mut incomplete = stopped();
        incomplete.not_run = None;
        phase.advance(Move::Investigate(Stopped {
            not_run: None,
            ..stopped()
        }));
        assert_eq!(phase, Phase::Around(incomplete));
    }

    #[test]
    fn investigation_finishes_with_the_untouched_targets() {
        let mut phase = Phase::Around(stopped());
        phase.advance(Move::Finished(vec!["other".into()]));
        let Phase::Done(Some(stop)) = phase else {
            panic!("finish the neighbourhood")
        };
        assert_eq!(stop.untouched_targets, ["other"]);
        assert_eq!(stop.first_case, stopped().first_case);
    }

    #[test]
    fn running_can_finish_without_a_stop() {
        let mut phase = Phase::Running;
        phase.advance(Move::Finished(Vec::new()));
        assert_eq!(phase, Phase::Done(None));
    }

    #[test]
    fn a_neighbour_shares_the_exact_module_and_test_binary() {
        let cases = [
            "bin tree::two",
            "bin tree::sub::two",
            "bin other::two",
            "bin2 tree::two",
        ]
        .map(|id| CaseId(id.into()));
        assert_eq!(
            neighbours(&CaseId("bin tree::one".into()), &cases),
            [cases[0].clone()]
        );
    }
}
