//! One reader per part of the document. Each returns its part, or why it is unknown.

pub mod capabilities;
pub mod config;
pub mod history;
pub mod label;
pub mod machine;
pub mod queue;

/// A count as the document's `u32`, saturating, since no list here comes near it.
pub(crate) fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A duration in whole milliseconds, saturating.
pub(crate) fn millis(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}
