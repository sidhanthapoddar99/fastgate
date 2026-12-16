//! The broker's entry points for the command line, the same on every platform. Where the broker
//! cannot run, each one refuses with [`unavailable`] before it reads or starts anything.

pub use crate::ending::{PassOn, die_by, pass_on, shell_code};
pub use crate::handed::Handed;
use fastgate_diag::Diagnostic;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitStatus;

/// A wrapped case's end: the child's status, which the wrapper passes on, and what went wrong
/// after the case ran, which leaves its result standing.
#[derive(Debug)]
pub struct Wrapped {
    pub status: ExitStatus,
    pub warnings: Vec<Diagnostic>,
}

/// Make a copy in the run of `run_file` for `case`, and run `after-copy` for it.
pub fn copy(run_file: &Path, case: Option<&str>) -> fastgate_diag::Result<Handed> {
    #[cfg(target_os = "linux")]
    return crate::handout::copy(run_file, case);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (run_file, case);
        Err(unavailable().boxed())
    }
}

/// Drop the copy `name` from the run of `run_file`.
pub fn drop(run_file: &Path, name: &str) -> fastgate_diag::Result<()> {
    #[cfg(target_os = "linux")]
    return crate::handout::drop(run_file, name);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (run_file, name);
        Err(unavailable().boxed())
    }
}

/// Run one case, `program` with `args`, on its own copy in the run of `run_file`.
pub fn wrap(
    run_file: &Path,
    program: &OsString,
    args: &[OsString],
) -> fastgate_diag::Result<Wrapped> {
    #[cfg(target_os = "linux")]
    return crate::wrap::wrap_scoped(run_file, program, args).map(|ended| Wrapped {
        status: ended.status,
        warnings: ended.warnings,
    });
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (run_file, program, args);
        Err(unavailable().boxed())
    }
}

/// The containers the broker started for the home whose database folder is `db_dir`, for a
/// caller that removes the home. Where the broker cannot run, it started none.
pub fn home_containers(db_dir: &Path) -> fastgate_diag::Result<Vec<String>> {
    #[cfg(target_os = "linux")]
    return crate::status::home_containers(db_dir);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = db_dir;
        Ok(Vec::new())
    }
}

/// Why the broker cannot run on this platform, or `None` where it can.
pub fn refusal() -> Option<Diagnostic> {
    #[cfg(target_os = "linux")]
    return None;
    #[cfg(not(target_os = "linux"))]
    Some(unavailable())
}

/// The broker's refusal on a platform where it cannot run.
pub fn unavailable() -> Diagnostic {
    Diagnostic::error(
        &fastgate_diag::codes::db::UNSUPPORTED_PLATFORM,
        format!(
            "db broker: unsupported on {}. Broker-specific local peer authentication, migration input watching, and borrower retirement proof are unavailable",
            std::env::consts::OS
        ),
    )
}
