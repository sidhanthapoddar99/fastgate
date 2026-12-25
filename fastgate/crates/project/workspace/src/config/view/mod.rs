//! What `config show`, `config explain` and `config schema` print. Explain and schema read the
//! committed JSON Schemas, and they build only with the `schema` feature.

#[cfg(feature = "schema")]
pub mod catalogue;
#[cfg(feature = "schema")]
pub mod explain;
pub mod explain_target;
mod files;
#[cfg(feature = "schema")]
pub(in crate::config) mod key_path;
#[cfg(feature = "schema")]
pub mod schema;
pub mod show;

pub use files::Values;
