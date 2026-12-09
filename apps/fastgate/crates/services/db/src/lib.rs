//! The test database broker: one shared PostgreSQL server per identity, a migrated template per
//! migration set, and a fresh copy of the template for each test case.
//!
//! A session opens a run. Its wrapper runs one case on a dedicated copy. Garbage collection
//! retires ended runs, and status reports the servers.

#[cfg(target_os = "linux")]
mod access;
#[cfg(target_os = "linux")]
pub mod bind;
#[cfg(target_os = "linux")]
mod borrower;
#[cfg(target_os = "linux")]
mod capacity;
#[cfg(target_os = "linux")]
mod case_record;
#[cfg(target_os = "linux")]
pub mod child;
#[cfg(target_os = "linux")]
pub mod control;
#[cfg(target_os = "linux")]
pub mod copy;
#[cfg(target_os = "linux")]
mod docker;
#[cfg(target_os = "linux")]
pub mod gc;
#[cfg(target_os = "linux")]
pub mod handout;
#[cfg(target_os = "linux")]
mod hook;
#[cfg(target_os = "linux")]
mod hook_worker;
#[cfg(target_os = "linux")]
pub mod ident;
#[cfg(target_os = "linux")]
mod inputs;
#[cfg(target_os = "linux")]
pub mod lease;
#[cfg(target_os = "linux")]
pub mod lifecycle;
#[cfg(target_os = "linux")]
mod lock;
#[cfg(target_os = "linux")]
pub mod procs;
#[cfg(target_os = "linux")]
mod prune;
#[cfg(target_os = "linux")]
pub mod records;
#[cfg(target_os = "linux")]
pub mod roles;
#[cfg(target_os = "linux")]
pub mod runfile;
#[cfg(target_os = "linux")]
pub mod server;
#[cfg(target_os = "linux")]
mod session;
#[cfg(target_os = "linux")]
pub mod spec;
#[cfg(target_os = "linux")]
pub mod status;
#[cfg(target_os = "linux")]
pub mod template;
#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
#[cfg(target_os = "linux")]
pub mod test_fixture;
#[cfg(target_os = "linux")]
pub mod timing;
#[cfg(target_os = "linux")]
mod unused;
#[cfg(target_os = "linux")]
pub mod wire;
#[cfg(target_os = "linux")]
pub mod wrap;

#[cfg(target_os = "linux")]
pub use borrower::{BorrowerAction, BorrowerMaintenance, Borrowers};
#[cfg(target_os = "linux")]
pub use capacity::Capacity;
#[cfg(target_os = "linux")]
pub use runfile::RunFile;
#[cfg(target_os = "linux")]
pub use session::{Closed, Opened, Session, SessionOptions, finish_run};
#[cfg(target_os = "linux")]
pub use spec::{Database, Hook};

/// The variable that names the run file for every process of a run.
pub const RUN_FILE_ENV: &str = "FASTGATE_DB_RUN_FILE";

#[cfg(not(target_os = "linux"))]
pub fn unavailable() -> fastgate_diag::Diagnostic {
    fastgate_diag::Diagnostic::error(
        &fastgate_diag::codes::db::UNSUPPORTED_PLATFORM,
        format!(
            "db broker: unsupported on {}. Broker-specific local peer authentication, migration input watching, and borrower retirement proof are unavailable",
            std::env::consts::OS
        ),
    )
}
