//! The cases of every run. A run keeps one packed value per target, and the names of a target's
//! cases are kept once, because a suite of many thousand cases runs again and again with the same
//! ones. A row per case and run took hundreds of megabytes, and seconds before and after each run.
//!
//! Builds from before the packed values keep a row per case in `keyed_case_run`, and the oldest
//! ones in `case_run`. They still share the store, so every reader here reads those rows too, and
//! every run written turns some of them into packed values.

mod convert;
mod names;
mod pack;
mod read;
mod sample;
#[cfg(test)]
mod tests;
mod write;

pub(crate) use convert::pack_older_rows;
pub(super) use read::{Scope, failures, histories};
pub(super) use sample::{Known, added_up, passed_first_attempts};
pub(crate) use write::CaseSets;
