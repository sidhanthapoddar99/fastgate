//! The config as people write it, in `.fastgate/`: one small file for the project, for each
//! language, recipe, resource and boundary.
//!
//! [`keys`] holds the types of the files. [`files`] says which files there are, [`tree`] puts them
//! into one tree, [`typed`] reads that tree, and [`lower`] makes the model from it, with what
//! [`facts`] says about the code. [`yaml`] writes the files.

/// The release that brought this form, and the oldest one that reads it.
pub const SINCE: &str = "0.9.0";

pub(crate) mod facts;
pub(crate) mod files;
mod folders;
mod hints;
pub mod home;
pub mod keys;
pub mod lower;
#[cfg(test)]
pub(crate) mod testing;
pub(in crate::config) mod tree;
pub(in crate::config) mod typed;
pub mod yaml;
