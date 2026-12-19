//! The first stage: what lands where, and the refusals that need no wait.

use crate::Request;
use crate::git;
use fastgate_diag::{Diagnostic, codes::git as code};
use fastgate_workspace::git::Worktree;
use std::path::{Path, PathBuf};

/// How many paths a refusal names.
const SHOWN: usize = 8;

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
    let holding = |name: &str| {
        let full = format!("refs/heads/{name}");
        let found = worktrees
            .iter()
            .find(|tree| tree.branch.as_deref() == Some(&full));
        found.map(|tree| tree.path.clone())
    };
    let checkout = holding(branch).ok_or_else(|| {
        refuse(
            &code::MERGE_NO_CHECKOUT,
            format!("no worktree has `{branch}` checked out; check it out in one, such as with `git worktree add <folder> {branch}`, and run the merge there"),
        )
    })?;
    let found = Found {
        into_checkout: holding(&into),
        into,
        checkout,
        main,
    };
    require_clean(&found.checkout, true)?;
    if let Some(receiving) = &found.into_checkout {
        require_clean(receiving, false)?;
    }
    Ok(found)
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

/// Refuses a checkout with uncommitted files, and with untracked ones when `untracked` is set.
pub(crate) fn require_clean(checkout: &Path, untracked: bool) -> fastgate_diag::Result<()> {
    let paths = git::changed(checkout, untracked)?;
    if paths.is_empty() {
        return Ok(());
    }
    let more = paths.len().saturating_sub(SHOWN);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    let kind = if untracked {
        "uncommitted or untracked files"
    } else {
        "uncommitted changes"
    };
    Err(refuse(
        &code::MERGE_CHECKOUT_DIRTY,
        format!(
            "{} has {kind}: {}{more}; commit, move or remove them first (`git -C {} status`)",
            checkout.display(),
            paths[..paths.len().min(SHOWN)].join(", "),
            checkout.display()
        ),
    ))
}

pub(crate) fn refuse(code: &'static fastgate_diag::Code, why: String) -> Box<Diagnostic> {
    Diagnostic::error(code, why).boxed()
}
