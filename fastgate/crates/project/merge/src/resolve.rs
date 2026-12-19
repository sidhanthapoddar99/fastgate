//! The first stage: what lands where, and the refusals that need no wait. Each of them runs
//! again under the checkout's lock before anything is written, because the repository may change
//! while the landing waits.

use crate::Request;
use crate::git;
use crate::moving;
use crate::owner::{self, Untracked};
use fastgate_diag::{Diagnostic, codes::git as code};
use fastgate_workspace::git::{Repo, Worktree};
use std::path::{Path, PathBuf};

/// What a landing works on, found before it waits for anything.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    /// The branch that receives the merge.
    pub(crate) into: String,
    /// The checkout that holds the branch to land.
    pub(crate) checkout: PathBuf,
    /// A checkout that holds the receiving branch, if any.
    pub(crate) into_checkout: Option<PathBuf>,
    /// The repository's main worktree.
    pub(crate) main: PathBuf,
    /// The repository's common git folder, which holds its merge lease.
    pub(crate) common: PathBuf,
}

pub(crate) fn resolve(request: &Request) -> fastgate_diag::Result<Found> {
    git::require_version(&request.from)?;
    let worktrees = Worktree::list(&request.from)?;
    let main = worktrees.first().map(|tree| tree.path.clone());
    let main = main.ok_or_else(|| refuse(&code::GIT_FAILED, "git lists no worktree".into()))?;
    let branch = &request.branch;
    if git::commit_of(&main, &format!("refs/heads/{branch}"))?.is_none() {
        return Err(refuse(
            &code::UNKNOWN_REF,
            format!("there is no local branch `{branch}` to land"),
        ));
    }
    let into = into(request, &main)?;
    for name in [branch, &into] {
        if git::is_symbolic(&main, &format!("refs/heads/{name}"))? {
            return Err(refuse(
                &code::MERGE_NO_TARGET,
                format!(
                    "`{name}` is a symbolic ref, another name for a branch; name the branch itself"
                ),
            ));
        }
    }
    let checkout = owner::holder(&main, branch)?.ok_or_else(|| {
        refuse(
            &code::MERGE_NO_CHECKOUT,
            format!("no worktree has `{branch}` checked out; check it out in one, such as with `git worktree add <folder> {branch}`, and run the merge there"),
        )
    })?;
    let found = Found {
        into_checkout: owner::holder(&main, &into)?,
        into,
        checkout,
        common: Repo::open(&main)?.common_dir()?,
        main,
    };
    early_clean(&found.checkout, Untracked::Count)?;
    if let Some(receiving) = &found.into_checkout {
        early_clean(receiving, Untracked::Allow)?;
    }
    Ok(found)
}

/// Refuses a dirty checkout before any wait. A checkout that an earlier landing was moving is left
/// to the locked stage, which settles that move first.
fn early_clean(checkout: &Path, untracked: Untracked) -> fastgate_diag::Result<()> {
    if moving::pending(checkout)? {
        return Ok(());
    }
    let head = git::commit_of(checkout, "HEAD")?.unwrap_or_default();
    owner::require_clean(checkout, &head, untracked)
}

/// The receiving branch: the request's, else the one `origin/HEAD` names. It must be a local
/// branch, and not the branch that lands.
fn into(request: &Request, main: &Path) -> fastgate_diag::Result<String> {
    let named = match &request.into {
        Some(name) => Some(name.clone()),
        None => git::origin_head(main)?,
    };
    let Some(into) = named else {
        return Err(refuse(
            &code::MERGE_NO_TARGET,
            "no branch to land on: pass `--into <branch>`, or write `into = \"<branch>\"` under `[merge]`, or set `origin/HEAD`".into(),
        ));
    };
    if into == request.branch {
        return Err(refuse(
            &code::MERGE_NO_TARGET,
            format!(
                "`{into}` is the branch that receives the merge; name the branch to land on it"
            ),
        ));
    }
    if git::commit_of(main, &format!("refs/heads/{into}"))?.is_none() {
        return Err(refuse(
            &code::MERGE_NO_TARGET,
            format!("there is no local branch `{into}` to land on"),
        ));
    }
    Ok(into)
}

pub(crate) fn refuse(code: &'static fastgate_diag::Code, why: String) -> Box<Diagnostic> {
    Diagnostic::error(code, why).boxed()
}
