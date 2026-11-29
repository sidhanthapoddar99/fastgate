//! The production runtime location and its machine-wide admission transaction.
pub(super) mod admission;
mod runtime;

pub use admission::Admission;
pub use runtime::PRIVATE_QUEUE_ENV;
pub(super) use runtime::{no_runtime, private_queue, runtime_queue};
