//! The pure per-test index. A target borrows its case and posting records from an authenticated
//! seal. Decisions use case bitsets and ask the caller to look up only dirty, eligible classes.

mod bits;
mod column;
mod decision;
mod hedge;
mod index;
mod inventory;
mod plan;
mod record;

pub use bits::Bits;
pub use column::{RecordedCase, TestsColumn};
pub use decision::{Credit, Decision, DirtyClass, Expiry, Marks, Relook};
pub use hedge::{Random, SplitMix64, landing_sample, shuffle};
pub use index::{Asked, TargetIndex};
pub use inventory::{CaseId, CaseSet, Current, Inventory};
pub use plan::Plan;

/// A cut index whose inputs cannot support a decision.
#[derive(Debug)]
pub enum Error {
    Invalid(&'static str),
    Limit(&'static str),
    Malformed(&'static str),
    Seal(fastgate_segment::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Invalid(reason) | Error::Limit(reason) | Error::Malformed(reason) => {
                f.write_str(reason)
            }
            Error::Seal(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Seal(error) => Some(error),
            _ => None,
        }
    }
}

impl From<fastgate_segment::Error> for Error {
    fn from(error: fastgate_segment::Error) -> Self {
        Error::Seal(error)
    }
}
