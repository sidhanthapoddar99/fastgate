//! A checkout's files following its branch. A landing moves a branch first, by one ref
//! transaction, and never moves it back. Only then does the checkout that holds the branch move
//! its index and files from the old commit to the new, under the checkout's lock, after the same
//! checks that came before the branch moved. When they cannot follow, the branch stays where it
//! went, and the landing says so, with the one command that finishes the move when the checkout
//! is still exactly at the old commit.

use crate::owner::{self, Untracked};
use crate::{git, guard};
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::Diagnostic;
use std::path::Path;

/// The checks before a branch moves: `checkout` holds `branch` at `old`, belongs to the
/// repository `main` is in, has no change against `old`, and nothing stands where the move to
/// `new` puts a path.
pub(crate) fn ready(
    main: &Path,
    checkout: &Path,
    branch: &str,
    (old, new): (&str, &str),
    untracked: Untracked,
) -> fastgate_diag::Result<()> {
    owner::confirm(main, checkout, branch, old, untracked)?;
    guard::check(checkout, old, new)
}

/// Why a checkout's files did not follow its branch, and the command that finishes the move when
/// its condition holds.
#[derive(Debug)]
pub(crate) struct Behind {
    pub(crate) why: Box<Diagnostic>,
    /// `git read-tree`, to run once the cause is gone, when the checkout's index and tracked
    /// files are still exactly the old commit.
    pub(crate) finish: Option<String>,
}

/// Moves the files of `checkout`, which holds `branch` now at `new`, from `old` to `new`, and checks
/// they arrived. The caller holds the checkout's lock, and `locks` pass on to the git writer.
pub(crate) fn follow(
    main: &Path,
    checkout: &Path,
    branch: &str,
    (old, new): (&str, &str),
    locks: &[&FileLock],
) -> Result<(), Behind> {
    let moved = owner::confirm_holder(main, checkout, branch, new)
        .and_then(|()| owner::require_clean(checkout, old, Untracked::Allow))
        .and_then(|()| guard::check(checkout, old, new))
        .and_then(|()| git::read_tree(checkout, old, new, locks))
        .and_then(|()| owner::require_clean(checkout, new, Untracked::Allow));
    moved.map_err(|why| Behind {
        finish: finish(main, checkout, branch, (old, new)),
        why,
    })
}

/// Why the files of `checkout`, which took `branch` while it moved and was never checked, were
/// left as they are.
pub(crate) fn untouched(main: &Path, checkout: &Path, branch: &str, moves: (&str, &str)) -> Behind {
    Behind {
        why: crate::resolve::refuse(
            &fastgate_diag::codes::git::MERGE_CHECKOUT_PENDING,
            format!(
                "{} checked out `{branch}` while it moved, so the merge did not touch its files",
                checkout.display()
            ),
        ),
        finish: finish(main, checkout, branch, moves),
    }
}

/// The command that finishes the move, when `checkout` still holds `branch` at `new` and its index
/// and tracked files are exactly `old`. Any other state has no one safe command.
fn finish(main: &Path, checkout: &Path, branch: &str, (old, new): (&str, &str)) -> Option<String> {
    owner::confirm_holder(main, checkout, branch, new).ok()?;
    owner::dirt(checkout, old, Untracked::Allow)
        .ok()
        .filter(owner::Dirt::is_empty)?;
    Some(format!(
        "git -C {} read-tree -m -u {old} {new}",
        quoted(&checkout.to_string_lossy())
    ))
}

/// `text` quoted for a POSIX shell.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_path_is_quoted_whole_for_the_shell() {
        assert_eq!(super::quoted("/a b/it's"), r"'/a b/it'\''s'");
    }
}
