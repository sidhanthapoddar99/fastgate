//! The config as people write it, in `.fastgate/`: one small file for the project, for each
//! language, recipe, resource and boundary.
//!
//! [`keys`] holds the types of the files, and [`yaml`] writes them.

/// The release that brought this form, and the oldest one that reads it.
pub const SINCE: &str = "0.9.0";

pub(crate) mod facts;
pub mod home;
pub mod keys;
#[cfg(test)]
pub(crate) mod testing;
pub mod yaml;
