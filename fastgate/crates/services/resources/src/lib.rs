//! The receipts of the services that a run starts. The queue keeps each receipt, and its charge,
//! until the service and its private storage are both proved gone.

mod receipt;
pub use receipt::{Entry, Owner, Phase, Pin, Prepared, Stop};

/// Change one reservation atomically, comparing its previous durable value.
pub trait Journal {
    fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String>;
}
