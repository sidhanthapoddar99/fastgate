//! What the kept runs of fastgate say: where their time went, what each target cost, and
//! everything about one run. Every answer is a pure function over the commands that
//! `fastgate-analytics` keeps, with no file, no store and no clock inside, so the same records
//! give the same answer wherever they came from: this machine's store or another one's export.
//!
//! Each answer can be written as JSON, and a reader of it draws its text from the same numbers.
//! A number that nobody measured is unknown and never zero, and a sum says how many of its parts
//! are unknown.

mod advice;
mod brief;
mod compare;
mod edits;
#[cfg(any(test, feature = "test-example"))]
pub mod example;
mod failures;
mod filter;
mod findings;
mod followed;
mod held;
mod hours;
mod machine;
mod misses;
mod numbers;
mod ram;
mod rebuilds;
mod reuse;
mod story;
mod summary;
#[cfg(test)]
mod tests;
mod trend;
mod writes;

pub use advice::{Advice, Aside, Suggested, advice, left_out, to_do};
pub use brief::{CacheAmount, CacheBrief};
pub use compare::{
    Alone, Change, Changes, Comparison, Counts, Did, FEW, Group, Judged, Numbers, OfFastgate, One,
    OnlyIn, Pair, RunKey, Side, Sides, SlowerUpdate, StagePair, Table, Taken, TargetKey,
    TargetPair, TwoRuns, Unlike, Verdict, compare, slower_since_update, two_runs,
};
pub use edits::edit_waits;
pub use failures::{BothWays, Failures, Met, failures};
pub use filter::Filter;
pub use findings::{
    Finding, Findings, MOST, Next, Rule, Sure, TargetCosts, findings, for_improve,
    unopened::{TargetAdvice, UnopenedCause, UnopenedTarget, causes as unopened_causes},
};
pub use followed::NoTime;
pub use held::OfOneProject;
pub use hours::{By, Clock, Hours, Row, What, hours, rest};
pub use machine::{AtOnce, Beside, MANY, Machine, Memory, MemoryOf, Waited, machine};
pub use misses::{MissAdvice, recurring_misses};
pub use numbers::{Bytes, Cost, ENOUGH, Part, Stage, Sum, Threads, Time, middle, share, stages};
pub use ram::{RamAdvice, RamBudget, ram_advice, used_ram};
pub use rebuilds::{ProgramSize, RebuildAdvice, recurring_builds};
pub use reuse::{Chosen, Named, Reason, Repeats, Reuse, ReusedOf, Runs, reuse};
pub use story::{
    About, Before, Behind, Difference, End, Failure, Grant, Holder, Later, Pass, Ran, Step, Story,
    Unit, Usual, held_up_in, story,
};
pub use summary::{
    Lacking, OfProject, OfResult, OfTarget, Read, RunRow, Summary, Wait, Whole, summary,
};
pub use trend::{OfDay, OfVersion, Trend, Turn, trend};
pub use writes::{WriteAdvice, recurring_writes};
