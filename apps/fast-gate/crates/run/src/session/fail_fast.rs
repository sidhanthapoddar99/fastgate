//! The run's phases and the evidence of work left after the first failure.

use crate::CaseId;
use crate::verdict::CaseStatus;
use serde::Serialize;

/// What a stopped run can say about its first failure and the remaining selection.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Stopped {
    pub target: String,
    pub first_case: Option<CaseId>,
    pub neighbourhood: Vec<CaseOutcome>,
    /// None means the stopped target's full selection could not be verified.
    pub not_run: Option<Vec<CaseId>>,
    /// Their case counts are unknown because these targets were never started.
    pub untouched_targets: Vec<String>,
}

impl Stopped {
    pub(super) fn pending(target: &str) -> Self {
        Self {
            target: target.to_owned(),
            first_case: None,
            neighbourhood: Vec::new(),
            not_run: None,
            untouched_targets: Vec::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct CaseOutcome {
    pub case: CaseId,
    pub status: CaseStatus,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum Phase {
    #[default]
    Running,
    Stopping(Stopped),
    Around(Stopped),
    Done(Option<Stopped>),
}

pub(super) enum Move {
    Failure(Stopped),
    Drained,
    Finished(Vec<String>),
}

impl Phase {
    pub fn advance(&mut self, event: Move) {
        *self = match (std::mem::take(self), event) {
            (Self::Running, Move::Failure(stop)) => Self::Stopping(stop),
            (Self::Stopping(stop), Move::Drained) => Self::Around(stop),
            (Self::Stopping(mut stop) | Self::Around(mut stop), Move::Finished(untouched)) => {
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
            first_case: Some(CaseId("bin tree::one".into())),
            neighbourhood: Vec::new(),
            not_run: Some(Vec::new()),
            untouched_targets: Vec::new(),
        }
    }

    #[test]
    fn a_run_moves_from_running_to_stopping_to_around_to_done() {
        let mut phase = Phase::Running;
        phase.advance(Move::Failure(stopped()));
        assert_eq!(phase, Phase::Stopping(stopped()));
        phase.advance(Move::Drained);
        assert_eq!(phase, Phase::Around(stopped()));
        phase.advance(Move::Finished(vec!["other".into()]));
        let Phase::Done(Some(stop)) = phase else {
            panic!("finish the neighbourhood")
        };
        assert_eq!(stop.untouched_targets, ["other"]);
        assert_eq!(stop.first_case, stopped().first_case);
    }

    #[test]
    fn a_run_can_finish_without_a_stop_or_without_any_neighbours_to_run() {
        let mut phase = Phase::Running;
        phase.advance(Move::Finished(Vec::new()));
        assert_eq!(phase, Phase::Done(None));
        let mut phase = Phase::Running;
        phase.advance(Move::Failure(stopped()));
        phase.advance(Move::Finished(Vec::new()));
        assert_eq!(phase, Phase::Done(Some(stopped())));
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
