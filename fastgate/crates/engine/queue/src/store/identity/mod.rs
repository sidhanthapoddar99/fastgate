//! The account queue location, boot identity and admission transaction.
pub(super) mod admission;
mod location;

pub use admission::Admission;
pub use location::boot_id;
#[cfg(feature = "test-queue")]
pub(crate) use location::private_disk_floor;
pub(crate) use location::private_runtime;
pub(super) use location::queue_path;
