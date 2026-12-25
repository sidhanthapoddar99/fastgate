//! From the merged tree to the [`resolve::Config`]: read the typed file, then resolve it into the
//! selection model.

mod after;
pub mod amount;
pub mod before;
pub mod check;
pub(in crate::config) mod checks;
mod circle;
pub(in crate::config) mod database;
pub mod duration;
pub mod gate;
pub mod graph;
pub mod join;
pub(in crate::config) mod names;
mod paths;
pub use paths::ROOT_WORD;
pub mod read;
pub mod recipes;
pub mod reserve;
pub mod resolve;
pub(in crate::config) mod resources;
mod rules;
pub mod runs;
mod services;
pub mod settings;
pub(in crate::config) mod skips;
mod values;
pub mod vulnerabilities;
