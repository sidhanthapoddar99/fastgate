//! The run graph records results and decides reuse for a project.
//!
//! [`Beside`] is the way there. It is a thread of its own, so trouble with the graph is never a
//! reason for a run to fail or to turn red: the run goes on without it, and one line says why. A run
//! says there when a work starts, when it sees a failure, and how the work ended.
//!
//! A work is what a pass is keyed by, whatever was asked of it and however it was built. Its scope
//! is what a failure of it counts for. A [`Row`] is one judged work with all that its result rests
//! on. Where a run does not know one of these fields, it writes no row and says which one.
//!
//! A question without a verified answer means the check must run.

mod answer;
mod beside;
mod changes;
mod desk;
mod files;
mod held;
mod keeper;
mod looking;
mod names;
mod numbers;
mod question;
mod row;
mod work;

pub use answer::{Answer, ReadFiles};
pub(crate) use beside::may_answer;
pub use beside::{Beside, Folder, Found, Masks, Opens, stopped_everywhere, withdraw_everywhere};
pub(crate) use numbers::{NAMED, Role};
pub use question::{Builds, Files, Proved, Purpose, Question, Reply, Written};
pub use row::{Asked, Built, CheckFiles, End, Facts, Origin, Over, Row, RunFact, Things, Verdict};
pub use work::{RunNumbers, Scope, Work, run_number};

#[cfg(test)]
mod tests;
