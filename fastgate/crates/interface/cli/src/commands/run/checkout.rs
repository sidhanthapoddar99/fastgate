//! Standalone runs share the checkout while a gate holds it exclusively.

use crate::commands::queue::project::Checkout;
use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_store::checkout_lock::{self, Hold, Unlockable};
use std::io::{self, Write};

/// Shares the checkout's lock for a standalone run. `None` means the project is not in a Git
/// checkout, so there is nothing to share.
pub(in crate::commands::run) fn hold(checkout: &Checkout) -> Result<Option<Hold>, Failure> {
    let Ok(repo) = checkout.repo() else {
        return Ok(None);
    };
    checkout_lock::share(&repo.git_dir, || {
        // A progress line on stderr, as a queue wait prints, so a `--json` document stays whole.
        let _ = writeln!(
            io::stderr().lock(),
            "fastgate: another run holds this checkout; waiting for it to end"
        );
    })
    .map(Some)
    .map_err(unlockable)
}

fn unlockable(Unlockable { path, error }: Unlockable) -> Failure {
    Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "the checkout's lock {} could not be taken: {error}",
            path.display()
        ),
    )
    .next(format!("ls -l {}", path.display()))
    .into()
}
