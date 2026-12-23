//! The detail of a selected row: a run that goes on, one that waits and what it waits for, or one
//! that ended.

pub(super) mod ended;
pub(super) mod history;
pub(super) mod run;
mod share;
pub(super) mod wait;
