//! Who holds a branch, and whether a checkout is exactly what the landing expects. Every check
//! that comes before a write runs again after each wait, under the checkout's lock, because the
//! checkout may have switched branch, gained a commit or taken an edit while the landing waited.

use crate::git;
use crate::resolve::refuse;
use fastgate_diag::codes::git as code;
use fastgate_workspace::git::{Repo, Worktree};
use std::path::{Path, PathBuf};

/// How many paths a refusal names.
const SHOWN: usize = 8;

/// Whether untracked files that Git does not ignore count as a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Untracked {
    Count,
    Allow,
}

/// The checkout that has `branch` checked out, if one has. Two is an error: git keeps a branch in
/// one worktree unless forced, and a landing cannot know which of two to move. So is a worktree
/// whose HEAD git cannot read, because it may be the one that holds `branch`.
pub(crate) fn holder(from: &Path, branch: &str) -> fastgate_diag::Result<Option<PathBuf>> {
    let full = format!("refs/heads/{branch}");
    let listed = Worktree::list(from)?;
    let unreadable = |tree: &&Worktree| {
        !tree.bare && tree.head.is_none() && tree.branch.is_none() && !tree.detached
    };
    if let Some(tree) = listed.iter().find(unreadable) {
        return Err(refuse(
            &code::MERGE_NO_CHECKOUT,
            format!(
                "git cannot read the HEAD of the worktree {}, so whether it holds `{branch}` is not known; repair it with `git worktree repair`, or remove it",
                tree.path.display()
            ),
        ));
    }
    let mut holding = listed
        .into_iter()
        .filter(|tree| tree.branch.as_deref() == Some(full.as_str()))
        .map(|tree| tree.path);
    let first = holding.next();
    if let Some(second) = holding.next() {
        return Err(refuse(
            &code::MERGE_NO_CHECKOUT,
            format!(
                "`{branch}` is checked out in two worktrees, {} and {}; keep it in one",
                first.unwrap_or_default().display(),
                second.display()
            ),
        ));
    }
    Ok(first)
}

/// Refuses unless `checkout` still holds `branch`, attached, at `tip`, with no change against it.
pub(crate) fn confirm(
    from: &Path,
    checkout: &Path,
    branch: &str,
    tip: &str,
    untracked: Untracked,
) -> fastgate_diag::Result<()> {
    confirm_holder(from, checkout, branch, tip)?;
    require_clean(checkout, tip, untracked)
}

/// Refuses unless `checkout` still holds `branch`, attached, `branch` is at `tip` and so is the
/// checkout's HEAD, and the checkout belongs to the repository `from` is in. A folder that git
/// still lists as a worktree can hold another clone by now, which has its own refs.
pub(crate) fn confirm_holder(
    from: &Path,
    checkout: &Path,
    branch: &str,
    tip: &str,
) -> fastgate_diag::Result<()> {
    let full = format!("refs/heads/{branch}");
    if !same_repository(from, checkout)? {
        return Err(refuse(
            &code::MERGE_TARGET_MOVED,
            format!(
                "{} is listed as a worktree of this repository but holds another repository, so the merge moved nothing there; run `git worktree prune`",
                checkout.display()
            ),
        ));
    }
    let holds = holder(from, branch)?.as_deref() == Some(checkout)
        && git::symbolic_head(checkout)?.as_deref() == Some(full.as_str())
        && git::commit_of(checkout, "HEAD")?.as_deref() == Some(tip);
    if !holds {
        return Err(refuse(
            &code::MERGE_TARGET_MOVED,
            format!(
                "{} no longer has `{branch}` checked out, so the merge moved nothing; run it again",
                checkout.display()
            ),
        ));
    }
    if git::commit_of(from, &full)?.as_deref() != Some(tip) {
        return Err(refuse(
            &code::MERGE_TARGET_MOVED,
            format!("`{branch}` moved while the merge ran, so it moved nothing; run it again"),
        ));
    }
    Ok(())
}

/// Whether `checkout` shares the common git folder of the repository `from` is in.
fn same_repository(from: &Path, checkout: &Path) -> fastgate_diag::Result<bool> {
    let common = |dir: &Path| Repo::open(dir)?.common_dir();
    Ok(common(from)? == common(checkout)?)
}

/// What differs in `checkout` from the commit `at`: its paths, and an index entry whose flag can
/// hide an edit, named as such.
pub(crate) struct Dirt {
    pub(crate) paths: Vec<String>,
    pub(crate) hidden: Option<String>,
}

impl Dirt {
    pub(crate) fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.hidden.is_none()
    }
}

/// Compares `checkout`'s index and files with `at`, from a copy of the index, so the check never
/// takes the index lock or rewrites it. A moved submodule counts, whatever the config says.
pub(crate) fn dirt(checkout: &Path, at: &str, untracked: Untracked) -> fastgate_diag::Result<Dirt> {
    let repo = Repo::open(checkout)?;
    let changed = repo.changed_since(at, |_| untracked == Untracked::Allow)?;
    let mut paths = changed.paths;
    paths.extend(changed.outside);
    if untracked == Untracked::Count {
        paths.extend(own_output(&repo)?);
    }
    paths.sort();
    paths.dedup();
    Ok(Dirt {
        paths,
        hidden: changed.hidden.map(|hidden| hidden.describe()),
    })
}

/// The untracked files that git does not ignore and that this process's own output leads to. The
/// shared reader leaves them out, so a run that writes its report into its checkout tests the
/// checkout it found; a landing commits what it finds, so its own report counts like any file.
fn own_output(repo: &Repo) -> fastgate_diag::Result<Vec<String>> {
    if fastgate_base::fs::own_output::files().is_empty() {
        return Ok(Vec::new());
    }
    let args = ["ls-files", "-z", "--others", "--exclude-standard"];
    let listed = fastgate_workspace::git::run_git(&repo.top, &args, &[])?.stdout;
    let names = listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty());
    let names = names.map(|name| String::from_utf8_lossy(name).into_owned());
    Ok(names
        .filter(|name| fastgate_base::fs::own_output::is_at(&repo.top, name))
        .collect())
}

/// Refuses a checkout whose index or files differ from `at`.
pub(crate) fn require_clean(
    checkout: &Path,
    at: &str,
    untracked: Untracked,
) -> fastgate_diag::Result<()> {
    let found = dirt(checkout, at, untracked)?;
    if let Some(hidden) = found.hidden {
        return Err(refuse(
            &code::MERGE_CHECKOUT_DIRTY,
            format!(
                "{} cannot be checked as clean: {hidden}; clear the flag with `git update-index`, then run the merge again",
                checkout.display()
            ),
        ));
    }
    if found.paths.is_empty() {
        return Ok(());
    }
    let more = found.paths.len().saturating_sub(SHOWN);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    let kind = match untracked {
        Untracked::Count => "uncommitted or untracked files",
        Untracked::Allow => "uncommitted changes",
    };
    Err(refuse(
        &code::MERGE_CHECKOUT_DIRTY,
        format!(
            "{} has {kind}: {}{more}; commit, move or remove them first (`git -C {} status`)",
            checkout.display(),
            found.paths[..found.paths.len().min(SHOWN)].join(", "),
            checkout.display()
        ),
    ))
}
