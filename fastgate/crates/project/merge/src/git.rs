//! The git commands a landing reads and writes. Every one runs through the workspace's git runner,
//! so a variable a hook set for another repository never points git elsewhere.

use fastgate_diag::{Diagnostic, codes::git as code};
use fastgate_workspace::git::{command, run_git};
use std::path::Path;

/// The oldest git with `merge-tree --write-tree`.
const OLDEST: (u32, u32) = (2, 38);

/// The merged tree, or the paths that conflict.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Merged {
    Clean(String),
    Conflicts(Vec<String>),
}

/// Refuses a git older than 2.38, which has no `merge-tree --write-tree`.
pub(crate) fn require_version(dir: &Path) -> fastgate_diag::Result<()> {
    let ran = run_git(dir, &["version"], &[])?;
    let text = String::from_utf8_lossy(&ran.stdout);
    let numbers = text.split_whitespace().nth(2).unwrap_or_default();
    let mut parts = numbers.split('.').map(str::parse::<u32>);
    let found = match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor),
        _ => {
            return Err(Diagnostic::error(
                &code::GIT_FAILED,
                format!(
                    "`git version` printed `{}`, which names no version",
                    text.trim()
                ),
            )
            .boxed());
        }
    };
    if found < OLDEST {
        return Err(Diagnostic::error(
            &code::MERGE_OLD_GIT,
            format!("git {numbers} is installed; `fastgate merge` needs git 2.38 or newer"),
        )
        .boxed());
    }
    Ok(())
}

/// The commit `rev` names, or `None` when it names none.
pub(crate) fn commit_of(dir: &Path, rev: &str) -> fastgate_diag::Result<Option<String>> {
    let peeled = format!("{rev}^{{commit}}");
    let args = [
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &peeled,
    ];
    let ran = run_git(dir, &args, &[1])?;
    Ok((ran.code == Some(0)).then(|| first_line(&ran.stdout)))
}

/// Whether `descendant` contains `ancestor`.
pub(crate) fn contains(
    dir: &Path,
    descendant: &str,
    ancestor: &str,
) -> fastgate_diag::Result<bool> {
    let args = ["merge-base", "--is-ancestor", ancestor, descendant];
    Ok(run_git(dir, &args, &[1])?.code == Some(0))
}

/// The branch `origin/HEAD` names, without its remote, or `None` when it names none.
pub(crate) fn origin_head(dir: &Path) -> fastgate_diag::Result<Option<String>> {
    let args = [
        "symbolic-ref",
        "--quiet",
        "--short",
        "refs/remotes/origin/HEAD",
    ];
    let ran = run_git(dir, &args, &[1, 128])?;
    let name = first_line(&ran.stdout);
    Ok(name.strip_prefix("origin/").map(str::to_owned))
}

/// Merges `theirs` into `ours` with `git merge-tree`, which writes objects and touches no checkout.
pub(crate) fn merge_tree(dir: &Path, ours: &str, theirs: &str) -> fastgate_diag::Result<Merged> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        "-z",
        ours,
        theirs,
    ];
    let ran = run_git(dir, &args, &[1])?;
    // With -z: the tree, then each conflicted path, each ended by NUL, then an empty entry.
    let mut entries = ran.stdout.split(|byte| *byte == 0);
    let tree = String::from_utf8_lossy(entries.next().unwrap_or_default()).into_owned();
    if ran.code == Some(0) {
        return Ok(Merged::Clean(tree));
    }
    let paths = entries
        .take_while(|entry| !entry.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    Ok(Merged::Conflicts(paths))
}

/// A commit of `tree` with these parents, written as an object that no ref points at yet.
pub(crate) fn commit_tree(
    dir: &Path,
    tree: &str,
    parents: &[&str],
    message: &str,
) -> fastgate_diag::Result<String> {
    let mut args = vec!["commit-tree", tree];
    for parent in parents {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", message]);
    Ok(first_line(&run_git(dir, &args, &[])?.stdout))
}

/// The files that differ from HEAD in `checkout`. With `untracked`, the untracked files that Git
/// does not ignore count too.
pub(crate) fn changed(checkout: &Path, untracked: bool) -> fastgate_diag::Result<Vec<String>> {
    let which = if untracked {
        "--untracked-files=all"
    } else {
        "--untracked-files=no"
    };
    let args = ["status", "--porcelain=v1", "-z", "--no-renames", which];
    let ran = run_git(checkout, &args, &[])?;
    // Each entry is two letters of state, a space and the path.
    let entries = ran.stdout.split(|byte| *byte == 0);
    let paths = entries
        .filter_map(|entry| entry.get(3..))
        .filter(|path| !path.is_empty());
    Ok(paths
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

/// Fast-forwards the branch `checkout` holds to `commit`, files and all. Git refuses unless
/// `commit` contains the branch's tip, so no commit is dropped. The command runs in its own process
/// group, so an interrupt from the terminal cannot stop it halfway.
pub(crate) fn fast_forward(checkout: &Path, commit: &str) -> fastgate_diag::Result<()> {
    let mut git = command(checkout)?;
    git.args(["merge", "--ff-only", "--quiet", "--no-edit", commit]);
    alone(&mut git);
    let out = fastgate_base::launch::output(&mut git).map_err(|why| {
        Diagnostic::error(
            &code::GIT_FAILED,
            format!("`git merge --ff-only` could not start: {why}"),
        )
        .boxed()
    })?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(Diagnostic::error(
        &code::GIT_FAILED,
        format!(
            "`git -C {} merge --ff-only {commit}` failed: {}",
            checkout.display(),
            said.trim()
        ),
    )
    .boxed())
}

/// Moves `branch` to `new` only while it still points at `old`: git's own compare and swap. False
/// when the branch had moved; an error when git failed for another reason.
pub(crate) fn swap_ref(
    dir: &Path,
    branch: &str,
    new: &str,
    old: &str,
    why: &str,
) -> fastgate_diag::Result<bool> {
    let name = format!("refs/heads/{branch}");
    let args = ["update-ref", "-m", why, &name, new, old];
    let mut git = command(dir)?;
    git.args(args);
    alone(&mut git);
    let out = fastgate_base::launch::output(&mut git).map_err(|why| {
        Diagnostic::error(
            &code::GIT_FAILED,
            format!("`git update-ref` could not start: {why}"),
        )
        .boxed()
    })?;
    if out.status.success() {
        return Ok(true);
    }
    if commit_of(dir, &name)?.as_deref() != Some(old) {
        return Ok(false);
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(Diagnostic::error(
        &code::GIT_FAILED,
        format!("`git update-ref {name}` failed: {}", said.trim()),
    )
    .boxed())
}

/// Commits every change in `checkout` on the branch it holds, and returns the new commit.
pub(crate) fn commit_all(checkout: &Path, message: &str) -> fastgate_diag::Result<String> {
    run_git(checkout, &["add", "--all"], &[])?;
    run_git(checkout, &["commit", "--quiet", "-m", message], &[])?;
    commit_of(checkout, "HEAD")?.ok_or_else(|| {
        Diagnostic::error(&code::GIT_FAILED, "the new commit cannot be read back").boxed()
    })
}

/// Starts `git` in a process group of its own, away from the terminal's interrupt.
fn alone(git: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        git.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        git.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
}

fn first_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.lines().next().unwrap_or_default().trim().to_owned()
}
