//! The config as people write it, in `.fastgate/`: one small file for the project, for each
//! language, recipe, resource and boundary.
//!
//! [`keys`] holds the types of the files, and [`yaml`] writes them.

pub mod home;
pub mod keys;
#[cfg(test)]
pub(crate) mod testing;
pub mod yaml;
