//! Reads project and global config into the typed model, with precedence and the source of every value.
//!
//! [`load`] finds `fast-gate.toml`, reads it into a tree where every value keeps its source,
//! reads the typed [`project::ProjectFile`] from the tree, and resolves it into a [`Config`] that
//! holds the selection [`fast_gate_select::Model`]. Every fault is a
//! [`fast_gate_diag::Diagnostic`] with the file, line, column and key.

// A diagnostic is large, and it travels only on the cold path of a failed load, where its size
// costs nothing that matters.
#![allow(clippy::result_large_err)]

pub mod de;
pub mod duration;
pub mod global;
mod include;
pub mod load;
pub mod merge;
pub mod options;
pub mod parse;
pub mod project;
pub mod read;
pub mod resolve;
pub mod source;
pub mod tree;

pub use load::{EXTRA_FILE, Find, Layer, LayerKind, LoadOptions, Loaded, PROJECT_FILE, find, load};
pub use options::{FlagValue, OPTIONS, OptionDef};
pub use resolve::{Config, Run};
pub use source::Source;
