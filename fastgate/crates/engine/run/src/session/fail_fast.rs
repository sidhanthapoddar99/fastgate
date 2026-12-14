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
    /// Parts of the stopping target whose case counts are unknown.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub untouched_parts: Vec<String>,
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
    pub first: Option<CaseId>,
    pub remaining: Option<Vec<CaseId>>,
    /// The runner went on with the first failure's neighbours itself, for as long as that pays, so
    /// those that remain do not run again.
    pub went_on: bool,
}

/// A move of the run's phase; [`Phase::advance`] is the one place a phase changes.
pub enum Move {
    Failure,
    Drained,
    Reconciled(NativeStop),
    Investigate(Stopped),
    Part {
        target: String,
        part: String,
        untouched: Vec<String>,
    },
    Finished(Vec<String>),
}

impl Phase {
    pub fn advance(&mut self, event: Move) {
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
            (
                Self::Around(mut stop),
                Move::Part {
                    target,
                    part,
                    untouched,
                },
            ) => {
                stop.target = target;
                for id in stop
                    .first_case
                    .iter_mut()
                    .chain(stop.not_run.iter_mut().flatten())
                    .chain(stop.neighbourhood.iter_mut().map(|case| &mut case.case))
                {
                    id.0 = super::parts::case_name(&part, &id.0);
                }
                if !untouched.is_empty() {
                    stop.target_completion = TargetCompletion::Stopped;
                }
                stop.untouched_parts = untouched;
                Self::Around(stop)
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
        // A result without a group, such as a file that did not load, is no case of a module.
        .filter(|id| first.group().is_some() && id.group() == first.group())
        .filter(|id| module(id) == module(first))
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
            untouched_parts: Vec::new(),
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
            went_on: false,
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
    fn a_stopped_part_scopes_the_evidence_to_its_parent_target() {
        let mut phase = Phase::Around(Stopped {
            target_completion: TargetCompletion::Complete,
            ..stopped()
        });
        phase.advance(Move::Part {
            target: "combined".into(),
            part: "first".into(),
            untouched: vec!["second".into()],
        });
        let Phase::Around(stop) = phase else {
            panic!("expected investigation")
        };
        assert_eq!(stop.target, "combined");
        assert_eq!(stop.first_case, Some(CaseId("first::bin tree::one".into())));
        assert_eq!(stop.untouched_parts, ["second"]);
        assert_eq!(stop.target_completion, TargetCompletion::Stopped);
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

    #[test]
    fn a_file_that_did_not_load_has_no_neighbours() {
        let files = [
            CaseId("tests/test_a.py".into()),
            CaseId("tests/test_b.py".into()),
        ];
        assert!(neighbours(&files[0], &files[1..]).is_empty());
    }
}
