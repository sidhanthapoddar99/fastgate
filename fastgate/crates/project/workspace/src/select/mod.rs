//! Pure selection: the boundaries, the path matcher, and the targets a change selects, each with its reason.
//!
//! [`model`] is the contract the config loader builds. [`Compiled::new`] compiles every glob of it.
//! [`select()`] turns changed paths into a [`Plan`], [`explain`] does it for one path, and
//! [`check_tree`] measures the globs against the tracked files. Nothing here does I/O, so every case
//! is testable with plain data.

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
pub use model::{Boundary, DatabasePaths, Model, Name, Pattern, Rule, Rung, SelectionKind, Target};
pub use plan::{
    Changes, Fate, Outcome, PathTrace, Place, Plan, Planned, Reason, RuleRef, Unseen,
    UnverifiedInput, Why,
};
pub use routes::Routes;
pub use rung::{among, for_rung, for_rung_with_inputs_and_configs, led_to, with_unseen};
pub use select::{deciding_rules, every_automatic, explain, full, select, trace};
pub use tree::check_tree;
