//! What a project's files say, in their own words: where a key stands, which value holds, and what
//! the schema of its file says about it. `config show` and `config explain` read it from here, so
//! both give the same key the same name and the same value.

#[cfg(feature = "schema")]
pub(super) mod address;
#[cfg(feature = "schema")]
pub(super) mod comment;
#[cfg(feature = "schema")]
pub(super) mod held;
mod mask;
#[cfg(feature = "schema")]
pub(super) mod shape;
#[cfg(feature = "schema")]
pub(super) mod unset;
mod values;

use mask::masked;
pub(super) use mask::{hide, is_secret};
pub use values::Values;
#[cfg(feature = "schema")]
use values::{CHECKS, UNIT};
pub(super) use values::{dotted, shown};
#[cfg(feature = "schema")]
pub(super) use values::{is_masked, leaves};
