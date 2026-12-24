//! The `group` backend: a run's trees are the processes below fastgate, which makes itself their
//! subreaper, found by walking `/proc` and shown empty by that walk.

pub mod asking;
pub mod ledger;
pub mod members;
pub mod reaper;
pub mod retire;
mod table;
pub mod tree;

/// The `group` backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Driver;
