//! The account queue location, boot identity and admission transaction.
pub(super) mod admission;
mod location;

pub use admission::Admission;
pub use location::PRIVATE_QUEUE_ENV;
pub(crate) use location::boot_id;
pub(super) use location::queue_path;
