//! A run of one kind of check shares the checkout, and one of several has it alone.

use crate::commands::queue::project::Checkout;
use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_store::checkout_lock::{self, Hold, Unlockable, Use};
use std::io::{self, Write};

/// Shares the checkout's lock for a run of the tests alone. `None` means the project is not in a Git
/// checkout, so there is nothing to share. `again` gives the command that asks for the same work.
pub(in crate::commands::run) fn hold(
    checkout: &Checkout,
    again: impl FnOnce() -> String,
) -> Result<Option<Hold>, Failure> {
    let Ok(repo) = checkout.repo() else {
        return Ok(None);
    };
    take(&repo.git_dir, Use::Shared, || (), again).map(Some)
}

/// Takes the lock of the checkout whose Git folder is `git_dir`. `waits` is called when another run
/// is in the way.
pub(in crate::commands) fn take(
    git_dir: &std::path::Path,
    how: Use,
    waits: impl FnOnce(),
    again: impl FnOnce() -> String,
) -> Result<Hold, Failure> {
    let why = match how {
        Use::Shared => "another run has this checkout for itself",
        Use::Alone => {
            "another run uses this checkout, and all checks of this one must see the same files"
        }
    };
    checkout_lock::take(git_dir, how, || {
        waits();
        // A progress line on stderr, as a queue wait prints, so a `--json` document stays whole.
        let _ = writeln!(
            io::stderr().lock(),
            "fastgate: {why}; waiting for it to end, see `fastgate queue`"
        );
    })
    .map_err(|why| unlockable(why, again))
}

fn unlockable(why: Unlockable, again: impl FnOnce() -> String) -> Failure {
    let path = why.path.display();
    let next = if why.passing {
        again()
    } else {
        format!("ls -l {path}")
    };
    Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "the checkout's lock {path} could not be taken: {}",
            why.error
        ),
    )
    .next(next)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_whose_holder_could_not_be_told_asks_for_the_same_run_again() {
        let next = |passing| {
            let why = Unlockable {
                path: "/r/.git/fastgate-checkout.lock".into(),
                error: io::Error::other("no answer"),
                passing,
            };
            let Failure(told) = unlockable(why, || "fastgate run quick".into());
            told[0].next_command().map(str::to_owned)
        };
        assert_eq!(next(true).as_deref(), Some("fastgate run quick"));
        let look = "ls -l /r/.git/fastgate-checkout.lock";
        assert_eq!(next(false).as_deref(), Some(look));
    }
}
