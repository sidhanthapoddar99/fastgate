//! Pure selection: the rule model, the path matcher, and the targets a change selects, each with its reason.
//!
//! [`model`] is the contract the config loader builds. [`Compiled::new`] validates it: every glob
//! compiles and every name refers to something. [`select`] turns changed paths into a [`Plan`],
//! [`explain`] does it for one path, and [`check_tree`] measures the rules against the tracked
//! files. Nothing here does I/O, so every rule is testable with plain data.

// A diagnostic is large, and it travels only on the cold path of a bad config, where its size
// costs nothing that matters.
#![allow(clippy::result_large_err)]

pub mod compiled;
pub mod matcher;
pub mod model;
pub mod plan;
pub mod reach;
pub mod select;
pub mod tree;

pub use compiled::{Compiled, validate};
pub use model::{
    GroupEdges, Model, Pattern, Rule, RuleAction, RuleOrigin, Rung, SelectionKind, Target, Tier,
};
pub use plan::{Changes, Covered, Fate, Outcome, PathTrace, Plan, Planned, Reason, RuleRef, Why};
pub use select::{explain, full, select, trace};
pub use tree::check_tree;
