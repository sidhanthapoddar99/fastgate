//! How a run holds its checkout's lock. A run that may reuse a pass holds it exclusively while it
//! looks passes up, so no other run changes the checkout while its inputs are verified, and
//! shares it from the moment it starts a command. A command may take the same lock shared, as
//! CTL's test scripts do, and would otherwise wait for its own run until a time cap. Any other run
//! shares the lock from the start. A run started inside a process that holds it exclusively is
//! part of that process's work, so it takes no lock and reuses nothing.

use super::{LOCK, enclosing, open_lock};
use crate::frame::spec::Failure;
use crate::runview::cache::Off;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_home::flock::FileLock;
use std::io::{self, Write};
use std::path::Path;

pub(in crate::commands::run) enum Hold {
    /// The project is not in a Git checkout.
    Outside,
    /// Taken exclusively, and held until the hold is dropped, shared after [`Hold::share`].
    Exclusive {
        lock: FileLock,
    },
    Shared {
        _lock: FileLock,
    },
    /// A process this run runs inside holds the checkout exclusively.
    Enclosed,
}

impl Hold {
    pub(in crate::commands::run) fn exclusive(&self) -> bool {
        matches!(self, Self::Exclusive { .. })
    }

    /// Lets other runs share the checkout from now on, before the run starts a command. A pass
    /// stored after it is still sound, because each one is checked against its inputs before
    /// and after its command, and a changed input refuses it.
    pub(in crate::commands::run) fn share(&self) -> io::Result<()> {
        match self {
            // On the open file that holds the lock exclusively, this converts it in place.
            Self::Exclusive { lock } => lock.file().lock_shared(),
            Self::Outside | Self::Shared { .. } | Self::Enclosed => Ok(()),
        }
    }

    /// Why this hold lets the run reuse no pass, when the run asked to hold it exclusively.
    pub(in crate::commands::run) fn off(&self) -> Option<Off> {
        match self {
            Self::Exclusive { .. } => None,
            Self::Outside => Some(Off::NoCheckout),
            Self::Shared { .. } => Some(Off::CheckoutBusy),
            Self::Enclosed => Some(Off::InsideHolder),
        }
    }
}

/// Takes the lock exclusively when `exclusive` and no other run holds it, and shared otherwise.
/// While another run holds it exclusively, this run waits for that run to end, unless that
/// holder is a process this run runs inside, which would then wait on itself.
pub(in crate::commands::run) fn take(root: &Path, exclusive: bool) -> Result<Hold, Failure> {
    let Ok(repo) = fastgate_git::Repo::open(root) else {
        return Ok(Hold::Outside);
    };
    let path = repo.git_dir.join(LOCK);
    if exclusive && let Ok(lock) = open_lock(&path, true, false) {
        return Ok(Hold::Exclusive { lock });
    }
    match open_lock(&path, false, false) {
        Ok(lock) => return Ok(Hold::Shared { _lock: lock }),
        Err(why) if why.kind() == io::ErrorKind::WouldBlock => {}
        Err(why) => return Err(unlockable(&path, &why)),
    }
    if enclosing::holds(&path).map_err(|why| unlockable(&path, &why))? {
        return Ok(Hold::Enclosed);
    }
    // A progress line on stderr, as a queue wait prints, so a `--json` document stays whole.
    let _ = writeln!(
        io::stderr().lock(),
        "fastgate: another run holds this checkout; waiting for it to end"
    );
    open_lock(&path, exclusive, true)
        .map(|lock| wrap(lock, exclusive))
        .map_err(|why| unlockable(&path, &why))
}

fn wrap(lock: FileLock, exclusive: bool) -> Hold {
    if exclusive {
        Hold::Exclusive { lock }
    } else {
        Hold::Shared { _lock: lock }
    }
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
