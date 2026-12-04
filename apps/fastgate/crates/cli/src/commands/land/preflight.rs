//! Pin the checkouts and catch refused landings before they ask for a gate.

mod busy;
mod git;
mod merge;

use fastgate_diag::{Diagnostic, Location, Result, codes};
use fastgate_git::{Inherited, Repo, Worktree};
use std::path::{Path, PathBuf};

pub(super) use git::git_command;

pub(super) fn default_branch(root: &Path) -> Result<String> {
    git::default_branch(root)
}

#[derive(Debug)]
pub(super) struct Draft {
    pub repo: PathBuf,
    pub slot: PathBuf,
    pub default: String,
    pub base: String,
    pub head: String,
}

pub(super) fn discover(from: &Path, branch: &str) -> Result<Draft> {
    let from = canonical(from)?;
    let list = Worktree::list(&from)?;
    let main = &list[0];
    if main.bare {
        return Err(refusal(&main.path, "landing requires a main checkout"));
    }
    let repo = canonical(&main.path)?;
    let default = git::default_branch(&repo)?;
    if branch == default {
        return Err(refusal(&repo, format!("`{branch}` is the default branch")));
    }
    let source = source_worktree(list.get(1..).unwrap_or_default(), branch, &repo)?;
    let slot = canonical(&source.path)?;
    if slot == repo {
        return Err(refusal(&slot, "the source and main checkout are the same"));
    }
    let head = listed_head(source)?;
    let base = listed_head(main)?;
    let draft = Draft {
        repo,
        slot,
        default,
        base,
        head,
    };
    validate(&draft, branch, &draft.head, Some(&draft.base))?;
    Ok(draft)
}

fn source_worktree<'a>(list: &'a [Worktree], branch: &str, repo: &Path) -> Result<&'a Worktree> {
    let source_ref = format!("refs/heads/{branch}");
    let mut matches = list
        .iter()
        .filter(|w| w.branch.as_deref() == Some(&source_ref));
    match (matches.next(), matches.next()) {
        (Some(w), None) => Ok(w),
        (None, _) => Err(refusal(
            repo,
            format!("no linked worktree holds local branch `{branch}`"),
        )),
        _ => Err(refusal(
            repo,
            format!("several linked worktrees hold `{branch}`"),
        )),
    }
}

fn listed_head(worktree: &Worktree) -> Result<String> {
    worktree
        .head
        .clone()
        .ok_or_else(|| refusal(&worktree.path, "the checkout has no commit"))
}

pub(super) fn check_queue<'a>(
    draft: &Draft,
    branch: &str,
    ahead: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<()> {
    let merge = merge::Preview::open(&draft.repo)?;
    merge.tree(branch, &draft.head, &draft.default, &draft.base)?;
    let mut tip = draft.base.clone();
    for (earlier, head) in ahead {
        merge.tree(branch, &draft.head, earlier, head)?;
        let tree = merge.tree(earlier, head, "the queue ahead of it", &tip)?;
        tip = merge.commit(&tree, head, &tip)?;
    }
    if tip != draft.base {
        merge.tree(branch, &draft.head, "the queued landings together", &tip)?;
    }
    Ok(())
}

/// Recheck both worktrees after a wait. A previous landing may advance the main checkout, but
/// changing the submitted source commit invalidates the request.
pub(super) fn validate(
    draft: &Draft,
    branch: &str,
    expected_source_head: &str,
    expected_main: Option<&str>,
) -> Result<String> {
    let source = open_source(draft)?;
    validate_source(&source, branch, expected_source_head)?;
    busy::gate_idle(&source.git_dir, &draft.slot)?;
    validate_main(draft, expected_main)
}

/// The caller holds the checkout's exclusive gate lock and keeps it through the source update.
pub(super) fn validate_source_under_lock(draft: &Draft, branch: &str, head: &str) -> Result<()> {
    validate_source(&open_source(draft)?, branch, head)
}

pub(super) fn validate_main(draft: &Draft, expected_main: Option<&str>) -> Result<String> {
    let repo = open_checkout(&draft.repo)?;
    if repo.git_dir != repo.common_dir()? || git::default_branch(&repo.top)? != draft.default {
        return Err(refusal(
            &repo.top,
            "the repository or its default branch changed",
        ));
    }
    require_branch(&repo.top, &draft.default)?;
    let head = read_head(&repo)?;
    if expected_main.is_some_and(|expected| expected != head) {
        return Err(refusal(&repo.top, "the default branch moved"));
    }
    require_clean(&repo, &head)?;
    Ok(head)
}

fn validate_source(repo: &Repo, branch: &str, head: &str) -> Result<()> {
    busy::no_process_in(&repo.top)?;
    require_branch(&repo.top, branch)?;
    if read_head(repo)? != head {
        return Err(refusal(
            &repo.top,
            format!("the submitted branch `{branch}` moved"),
        ));
    }
    require_clean(repo, head)
}

fn open_source(draft: &Draft) -> Result<Repo> {
    let main = open_checkout(&draft.repo)?;
    let source = open_checkout(&draft.slot)?;
    if source.git_dir == main.git_dir || source.common_dir()? != main.common_dir()? {
        return Err(refusal(&source.top, "the source is a different repository"));
    }
    Ok(source)
}

fn open_checkout(path: &Path) -> Result<Repo> {
    let repo = Repo::open_with(path, &Inherited::default())?;
    if canonical(&repo.top)? != path || canonical(path)? != path {
        return Err(refusal(path, "the checkout path changed"));
    }
    Ok(repo)
}

fn canonical(path: &Path) -> Result<PathBuf> {
    let allowed = |p: &Path| !fastgate_tree::forbidden(p);
    if !allowed(path) {
        return Err(refusal(path, "the checkout names a credential path"));
    }
    let real = path
        .canonicalize()
        .map_err(|e| refusal(path, format!("cannot open checkout: {e}")))?;
    if !allowed(&real) {
        return Err(refusal(path, "the checkout resolves to a credential path"));
    }
    Ok(real)
}

fn read_head(repo: &Repo) -> Result<String> {
    repo.head()?
        .ok_or_else(|| refusal(&repo.top, "the checkout has no commit"))
}

fn require_branch(path: &Path, branch: &str) -> Result<()> {
    if git::at_branch(path, branch)? {
        Ok(())
    } else {
        Err(refusal(
            path,
            format!("the checkout no longer holds `{branch}`"),
        ))
    }
}

fn require_clean(repo: &Repo, head: &str) -> Result<()> {
    git::no_operation(repo)?;
    if repo.clean_at(head, |path| !fastgate_tree::forbidden(path))? {
        return Ok(());
    }
    Err(refusal(
        &repo.top,
        "the checkout has uncommitted changes or cannot be verified",
    ))
}

fn refusal(path: &Path, cause: impl Into<String>) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(&codes::git::GIT_FAILED, cause)
            .at(Location::file(path))
            .next("git status --short"),
    )
}

#[cfg(test)]
mod tests;
