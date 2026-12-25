//! The config as people write it, in `.fastgate/`: one small file for the project, for each
//! language, recipe, resource and boundary.
//!
//! [`keys`] holds the types of the files. [`files`] says which files there are, [`tree`] puts them
//! into one tree, [`typed`] reads that tree, and [`lower`] makes the model from it, with what
//! [`facts`] says about the code.

pub(in crate::config) mod facts;
pub(in crate::config) mod files;
mod hints;
pub mod keys;
pub mod lower;
pub(in crate::config) mod tree;
pub(in crate::config) mod typed;
