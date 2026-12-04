//! Linux RAM build placement and verified incremental reclamation have no portable backing.

#[path = "../builds/budget.rs"]
mod budget;
pub use budget::Budget;

pub mod sweep {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Receipt {
        pub run: String,
        pub at_ms: u64,
        pub all_incremental: bool,
        pub removed: u64,
        pub reclaimed_bytes: u64,
    }
}
