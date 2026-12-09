//! Standalone runs share the checkout while a gate holds it exclusively.

#[cfg(target_os = "linux")]
use super::enclosing;
use super::{LOCK, open_lock};
use crate::frame::spec::Failure;
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::io::{self, Write};
use std::path::Path;

pub(in crate::commands::run) enum Hold {
    /// The project is not in a Git checkout.
    Outside,
    Shared {
        _lock: FileLock,
    },
    /// A process this run runs inside holds the checkout exclusively.
    #[cfg(target_os = "linux")]
    Enclosed,
}

pub(in crate::commands::run) fn take(root: &Path) -> Result<Hold, Failure> {
    let Ok(repo) = fastgate_workspace::git::Repo::open(root) else {
        return Ok(Hold::Outside);
    };
    let path = repo.git_dir.join(LOCK);
    match open_lock(&path, false, false) {
        Ok(lock) => return Ok(Hold::Shared { _lock: lock }),
        Err(why) if why.kind() == io::ErrorKind::WouldBlock => {}
        Err(why) => return Err(unlockable(&path, &why)),
    }
    #[cfg(target_os = "linux")]
    if enclosing::holds(&path).map_err(|why| unlockable(&path, &why))? {
        return Ok(Hold::Enclosed);
    }
    // A progress line on stderr, as a queue wait prints, so a `--json` document stays whole.
    let _ = writeln!(
        io::stderr().lock(),
        "fastgate: another run holds this checkout; waiting for it to end"
    );
    open_lock(&path, false, true)
        .map(|lock| Hold::Shared { _lock: lock })
        .map_err(|why| unlockable(&path, &why))
}

fn unlockable(path: &Path, why: &io::Error) -> Failure {
    Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "the checkout's lock {} could not be taken: {why}",
            path.display()
        ),
    )
    .next(format!("ls -l {}", path.display()))
    .into()
}
