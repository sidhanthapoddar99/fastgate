//! The store's segments: what a writer's batch holds, the records and their codes, publishing one
//! segment per writer, and reading a view of the segments newest first.

pub(crate) mod batch;
pub(crate) mod cross_clean;
mod lookup;
mod publish;
pub(crate) mod records;
mod view;

pub use batch::{Batch, MAX_CANDIDATES};
pub use lookup::{Found, Hit};
pub use publish::Published;
pub use view::{Segments, Skipped};

/// A segment fault as the system's error: a read or write that failed is itself, and bytes that
/// break the layout say how.
pub(crate) fn io_error(e: fastgate_segment::Error) -> std::io::Error {
    match e {
        fastgate_segment::Error::Io(e) => e,
        other => std::io::Error::other(other.to_string()),
    }
}
