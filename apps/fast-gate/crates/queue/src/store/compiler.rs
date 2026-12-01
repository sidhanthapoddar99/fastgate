//! Extra CPU charged to a child only for its authorized compiler invocation.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Loan {
    pub(crate) pid: u32,
    pub(crate) start: u64,
    pub(crate) extra: u32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Phase {
    #[default]
    Base,
    Charged(Loan),
}

pub(crate) enum Move {
    Reserve(Loan),
    Retire { pid: u32, start: u64 },
}

impl Phase {
    pub(crate) fn is_base(&self) -> bool {
        *self == Self::Base
    }

    pub(crate) fn loan(self) -> Option<Loan> {
        match self {
            Self::Base => None,
            Self::Charged(loan) => Some(loan),
        }
    }

    pub(crate) fn threads(self) -> u32 {
        self.loan().map_or(0, |loan| loan.extra)
    }

    pub(crate) fn advance(self, event: Move) -> Option<Self> {
        match (self, event) {
            (Self::Base, Move::Reserve(loan)) if (1..=3).contains(&loan.extra) => {
                Some(Self::Charged(loan))
            }
            (Self::Charged(loan), Move::Retire { pid, start })
                if (pid, start) == (loan.pid, loan.start) =>
            {
                Some(Self::Base)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOAN: Loan = Loan {
        pid: 41,
        start: 78,
        extra: 3,
    };

    #[test]
    fn a_reserved_loan_is_charged_and_can_only_return_for_the_exact_compiler() {
        let charged = Phase::Base.advance(Move::Reserve(LOAN)).unwrap();
        assert_eq!(charged.threads(), 3);
        assert!(charged.advance(Move::Reserve(LOAN)).is_none());
        assert!(
            charged
                .advance(Move::Retire { pid: 41, start: 79 })
                .is_none()
        );
        assert_eq!(
            charged.advance(Move::Retire { pid: 41, start: 78 }),
            Some(Phase::Base)
        );
    }
}
