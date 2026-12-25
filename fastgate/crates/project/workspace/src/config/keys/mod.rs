//! The keys each config file takes, as typed structs: the one definition the loader, the JSON
//! Schemas and `config explain` all read.

pub mod beta;
pub mod boundaries;
pub mod database;
pub mod gate;
pub mod global;
pub mod merge;
pub mod options;
pub mod project;
pub mod recipe;
pub mod resource;
pub mod reuse;
pub mod service;
pub(crate) mod set;
pub mod share_builds;
pub mod skip;
pub mod target;
pub mod test_profile;
pub mod vulnerabilities;
pub mod words;
