//! The test database broker: one shared PostgreSQL server per identity, a migrated template per
//! migration set, and a fresh copy of the template for each test case.
//!
//! [`Session`] opens a run: the server, the template and the run file. [`wrap::wrap`] runs one case
//! on its own copy. [`gc`] drops what dead runs left, and [`status`] reports the servers.

mod access;
pub mod bind;
mod borrower;
mod capacity;
mod case_record;
pub mod child;
pub mod control;
pub mod copy;
mod docker;
pub mod gc;
pub mod handout;
mod hook;
mod hook_worker;
pub mod ident;
mod inputs;
pub mod lease;
pub mod lifecycle;
mod lock;
pub mod procs;
mod prune;
pub mod records;
pub mod roles;
pub mod runfile;
pub mod server;
mod session;
pub mod spec;
pub mod status;
pub mod template;
#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub mod test_fixture;
pub mod timing;
mod unused;
pub mod wire;
pub mod wrap;

pub use borrower::{BorrowerAction, BorrowerMaintenance, Borrowers};
pub use capacity::Capacity;
pub use runfile::{RUN_FILE_ENV, RunFile};
pub use session::{Closed, Opened, Session, SessionOptions, finish_run};
pub use spec::{Database, Hook};
