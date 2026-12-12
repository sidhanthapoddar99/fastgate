//! What `config show`, `config explain` and `config schema` print. Explain and schema read the
//! JSON Schemas the config types generate, so they build only with the `schema` feature.

#[cfg(feature = "schema")]
pub mod explain;
pub mod explain_target;
#[cfg(feature = "schema")]
mod key_path;
#[cfg(feature = "schema")]
pub mod schema;
pub mod show;
