//! One reader per part of the document. Each returns its part, or why it is unknown.

pub(crate) mod activity;
pub(crate) mod capabilities;
pub(crate) mod commands;
pub(crate) mod config;
mod graph;
pub(crate) mod history;
pub(crate) mod label;
pub(crate) mod machine;
pub(crate) mod queue;

/// A count as the document's `u32`, saturating, since no list here comes near it.
pub(crate) fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
