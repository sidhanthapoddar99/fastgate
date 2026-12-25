//! The first stage: what lands where, and the refusals that need no wait. Each of them runs
//! again under the checkout's lock before anything is written, because the repository may change
//! while the landing waits.

use crate::Request;
use crate::git;
use crate::owner::{self, Untracked};
use fastgate_base::fs::file::FileId;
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
    /// What `common` was when the merge found it: a folder replaced at the same path holds
    /// another repository's refs.
    pub(crate) common_id: FileId,
}

pub(crate) fn resolve(request: &Request) -> fastgate_diag::Result<Found> {
    if cfg!(windows) && !request.dry_run {
        return Err(refuse(
            &code::MERGE_NO_LOCK_PASSING,
            "`fastgate merge` cannot land on Windows yet: a lock cannot pass to the git writers and the version command there, so one could outlive fastgate and write beside the next merge. Nothing was written. `--dry-run` works; land from Linux or macOS, or with git. Landing on Windows needs each writer in a Job that ends with fastgate".into(),
        ));
    }
    if let Some(index) = std::env::var_os("GIT_INDEX_FILE").filter(|_| !request.dry_run) {
        // Git's writers here use each checkout's own index; a hook's index would be the one
        // checked and not the one written.
        return Err(refuse(
            &code::FOREIGN_CHECKOUT,
            format!(
                "`GIT_INDEX_FILE` is `{}`, and a landing checks and writes each checkout's own index, so nothing was written; unset it, or land from outside the hook",
                Path::new(&index).display()
            ),
        ));
    }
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
    let common = Repo::open(&main)?.common_dir()?;
    let found = Found {
        into_checkout: owner::holder(&main, &into)?,
        into,
        checkout,
        common_id: crate::bound::id(&common)?,
        common,
        main,
    };
    git::require_real_history(&found.main, &found.common)?;
    early_clean(&found.checkout, Untracked::Count)?;
    if let Some(receiving) = &found.into_checkout {
        early_clean(receiving, Untracked::Allow)?;
    }
    Ok(found)
}

/// Refuses a dirty checkout before any wait.
fn early_clean(checkout: &Path, untracked: Untracked) -> fastgate_diag::Result<()> {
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
            "no branch to land on: pass `--into <branch>`, or write `merge: { into: <branch> }` in `.fastgate/fastgate.yaml`, or set `origin/HEAD`".into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn request(dry_run: bool) -> Request {
        Request {
            from: std::env::temp_dir().join("fastgate-merge-no-repository"),
            branch: "feature".into(),
            into: Some("main".into()),
            version: Vec::new(),
            version_args: Vec::new(),
            after: Vec::new(),
            dry_run,
        }
    }

    #[test]
    fn a_landing_refuses_on_windows_before_it_reads_anything_and_a_dry_run_does_not() {
        let refused = |dry_run| resolve(&request(dry_run)).err().map(|why| why.code.id);
        assert_eq!(refused(false) == Some("FG3032"), cfg!(windows));
        assert_ne!(refused(true), Some("FG3032"));
    }
}
