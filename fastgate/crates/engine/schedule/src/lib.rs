//! The queue's scheduling rules as pure functions over data: the records a ticket and a lease hold,
//! the budget the reserve leaves, and the plan that says which waiters start now and why each other
//! one waits. The rules inside one run, which of its work gets a free thread or free memory next, are
//! in [`run_table`]. Nothing here reads the host, a file or a lock; the queue reads them and hands
//! the numbers in, so every rule can be tested on any machine.

pub mod claim;
#[cfg(any(test, feature = "test-defaults"))]
mod fixtures;
pub mod model;
pub mod reason;
pub mod request;
pub mod run_table;
pub mod schedule;

pub use model::{
    Ask, Budget, Cap, Class, Limits, Machine, POOL_PREFIX, Priority, Slot, connection_pool,
};
pub use request::{Request, Wait};
