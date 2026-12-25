//! The config as people write it, in `.fastgate/`: one small file for the project, for each
//! language, recipe, resource and boundary.
//!
//! [`keys`] holds the types of the files, and [`lower`] turns them into the model.

pub mod keys;
pub mod lower;
