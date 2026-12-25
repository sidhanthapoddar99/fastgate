//! Pure selection: the rule model, the path matcher, and the targets a change selects, each with its reason.
//!
//! [`model`] is the contract the config loader builds. [`Compiled::new`] validates it: every glob
//! compiles and every name refers to something. [`select()`] turns changed paths into a [`Plan`],
//! [`explain`] does it for one path, and [`check_tree`] measures the rules against the tracked
//! files. Nothing here does I/O, so every rule is testable with plain data.

pub mod braces;
pub mod chosen;
pub mod compiled;
mod hand;
pub mod leads;
pub mod matcher;
pub mod model;
pub mod plan;
pub mod reach;
mod routes;
pub mod rung;
// Keep the selection algorithm module available at its existing public path.
#[allow(clippy::module_inception)]
pub mod select;
pub mod tree;

pub use compiled::{Compiled, validate};
pub use leads::{Leads, Led, Suite};
pub use model::{
    DatabasePaths, GroupEdges, Model, Name, Pattern, Rule, RuleAction, RuleOrigin, Rung,
    SelectionKind, Target, Tier,
};
pub use plan::{
    Changes, Covered, Fate, Outcome, PathTrace, Place, Plan, Planned, Reason, RuleRef, Unseen,
    UnverifiedInput, Why,
};
pub use routes::Routes;
pub use rung::{among, for_rung, for_rung_with_inputs_and_configs, with_unseen};
pub use select::{covered, deciding_rules, every_automatic, explain, full, select, trace};
pub use tree::check_tree;
