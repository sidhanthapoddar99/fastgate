//! Moving a checked-out branch with its files, recoverably.
//!
//! Git cannot move a checkout's files and its branch in one step. A move writes a journal in the
//! checkout's git folder first, then moves the files with `read-tree`, then moves the branch in a
//! ref transaction that also checks any other ref the move depends on. When the transaction fails
//! the files go back. When the process dies in between, the journal stays, and the next landing
//! that takes the checkout's lock settles it: a state the journal explains is finished or undone,
//! and any other state is left alone and refused.

use crate::git;
use crate::owner::{self, Untracked};
use crate::resolve::refuse;
use fastgate_base::fs::{atomic, flock::FileLock, regular};
use fastgate_diag::codes::git as code;
use std::path::{Path, PathBuf};

/// The journal's name in a worktree's git folder.
const JOURNAL: &str = "fastgate-merge-move";

/// The most bytes a journal may hold: three lines of a ref and two commit IDs.
const LONGEST: usize = 4096;

/// One move: `branch`, a full ref, from the commit `from` to the commit `to`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Journal {
    branch: String,
    from: String,
    to: String,
}

impl Journal {
    fn text(&self) -> String {
        format!("{}\n{}\n{}\n", self.branch, self.from, self.to)
    }

    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let (branch, from, to) = (lines.next()?, lines.next()?, lines.next()?);
        Some(Self {
            branch: branch.to_owned(),
            from: from.to_owned(),
            to: to.to_owned(),
        })
    }
}

fn journal_path(checkout: &Path) -> fastgate_diag::Result<PathBuf> {
    Ok(git::git_dir(checkout)?.join(JOURNAL))
}

/// Whether an earlier move of `checkout` left its journal.
pub(crate) fn pending(checkout: &Path) -> fastgate_diag::Result<bool> {
    Ok(journal_path(checkout)?.exists())
}

/// Moves `branch`, checked out in `checkout`, and its files from `from` to `to`, while every ref in
/// `verify` holds its commit. False when a ref had moved, with everything put back. The caller
/// holds the checkout's lock, and `locks` pass on to each git writer.
pub(crate) fn advance(
    checkout: &Path,
    branch: &str,
    (from, to): (&str, &str),
    verify: &[(&str, &str)],
    locks: &[&FileLock],
) -> fastgate_diag::Result<bool> {
    let journal = Journal {
        branch: format!("refs/heads/{branch}"),
        from: from.to_owned(),
        to: to.to_owned(),
    };
    let path = journal_path(checkout)?;
    // A journal lost to a power cut leaves a checkout that a later landing refuses as dirty, so a
    // folder flush that failed costs a refusal, never a wrong move.
    let _durable_or_not = atomic::write(&path, journal.text().as_bytes())?;
    if let Err(refused) = git::read_tree(checkout, from, to, locks) {
        forget(&path)?;
        return Err(refused);
    }
    let swapped = git::transaction(checkout, verify, (&journal.branch, to, from), locks);
    if !matches!(swapped, Ok(true)) {
        // The branch stayed, so its files go back, and the journal goes once they are back.
        git::read_tree(checkout, to, from, locks)?;
        forget(&path)?;
        return swapped;
    }
    finished(checkout, &journal)?;
    forget(&path)?;
    Ok(true)
}

/// Settles what an earlier move of `checkout` left, under the checkout's lock: a move that
/// finished, or never moved the files, needs nothing; a move whose files moved but whose branch
/// did not has its files put back. Any other state is refused and left as it is.
pub(crate) fn settle(checkout: &Path, locks: &[&FileLock]) -> fastgate_diag::Result<()> {
    let path = journal_path(checkout)?;
    let text = match regular::read(&path, LONGEST) {
        Ok(None) => return Ok(()),
        Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    };
    let Some(journal) = Journal::parse(&text) else {
        return Err(unsettled(checkout, &path, "it cannot be read"));
    };
    let at = git::commit_of(checkout, &journal.branch)?;
    let tree_at = |commit: &str| -> fastgate_diag::Result<bool> {
        Ok(owner::dirt(checkout, commit, Untracked::Allow)?.is_empty())
    };
    if at.as_deref() == Some(journal.to.as_str()) && tree_at(&journal.to)? {
        return forget(&path);
    }
    if at.as_deref() == Some(journal.from.as_str()) {
        if tree_at(&journal.from)? {
            return forget(&path);
        }
        if tree_at(&journal.to)? {
            git::read_tree(checkout, &journal.to, &journal.from, locks)?;
            return forget(&path);
        }
    }
    Err(unsettled(
        checkout,
        &path,
        &format!(
            "{} is at {} and its files match neither {} nor {}",
            journal.branch,
            at.as_deref().map_or("no commit", git::short),
            git::short(&journal.from),
            git::short(&journal.to)
        ),
    ))
}

/// Refuses unless the move ended as it should: the branch at `to`, still attached in the
/// checkout, and the index and files at `to`.
fn finished(checkout: &Path, journal: &Journal) -> fastgate_diag::Result<()> {
    let at = git::commit_of(checkout, &journal.branch)?;
    let head = git::symbolic_head(checkout)?;
    let clean = owner::dirt(checkout, &journal.to, Untracked::Allow)?.is_empty();
    if at.as_deref() == Some(journal.to.as_str())
        && head.as_deref() == Some(journal.branch.as_str())
        && clean
    {
        return Ok(());
    }
    Err(refuse(
        &code::GIT_FAILED,
        format!(
            "after moving {} to {}, {} does not hold it with its files; look at `git -C {} status`",
            journal.branch,
            git::short(&journal.to),
            checkout.display(),
            checkout.display()
        ),
    ))
}

fn forget(path: &Path) -> fastgate_diag::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(why) => Err(refuse(
            &code::GIT_FAILED,
            format!(
                "the merge journal {} cannot be removed ({why})",
                path.display()
            ),
        )),
    }
}

fn unsettled(checkout: &Path, journal: &Path, why: &str) -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::MERGE_CHECKOUT_DIRTY,
        format!(
            "an earlier merge stopped while it moved {}, and {why}; look at `git -C {} status`, put the checkout right, then remove {}",
            checkout.display(),
            checkout.display(),
            journal.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_journal_reads_back_as_written_and_a_torn_one_reads_as_none() {
        let journal = Journal {
            branch: "refs/heads/main".into(),
            from: "a".repeat(40),
            to: "b".repeat(40),
        };
        assert_eq!(Journal::parse(&journal.text()), Some(journal));
        assert_eq!(Journal::parse("refs/heads/main\nabc\n"), None);
    }
}
