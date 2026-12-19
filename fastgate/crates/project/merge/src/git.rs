//! The git commands a landing reads and writes. Every one runs through the workspace's git runner,
//! so a variable a hook set for another repository never points git elsewhere.

use fastgate_base::fs::flock::FileLock;
use fastgate_diag::{Diagnostic, codes::git as code};
use fastgate_workspace::git::{Ran, command, run_git};
use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;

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

/// The branch `checkout`'s HEAD is attached to, as a full ref, or `None` at a detached HEAD.
pub(crate) fn symbolic_head(checkout: &Path) -> fastgate_diag::Result<Option<String>> {
    let ran = run_git(checkout, &["symbolic-ref", "--quiet", "HEAD"], &[1])?;
    Ok((ran.code == Some(0)).then(|| first_line(&ran.stdout)))
}

/// Whether the ref `name` is a symbolic ref, an alias of another branch.
pub(crate) fn is_symbolic(dir: &Path, name: &str) -> fastgate_diag::Result<bool> {
    let ran = run_git(dir, &["symbolic-ref", "--quiet", name], &[1, 128])?;
    Ok(ran.code == Some(0))
}

/// The git folder of `checkout`'s own worktree, absolute.
pub(crate) fn git_dir(checkout: &Path) -> fastgate_diag::Result<std::path::PathBuf> {
    let ran = run_git(checkout, &["rev-parse", "--absolute-git-dir"], &[])?;
    Ok(first_line(&ran.stdout).into())
}

/// Moves `checkout`'s index and files from the tree of `from` to the tree of `to` with
/// `git read-tree -m -u`, which refuses a local change to a path the move touches and an untracked
/// file in the way. It overwrites an ignored one, so the caller checks those first. The ref does
/// not move.
pub(crate) fn read_tree(
    checkout: &Path,
    from: &str,
    to: &str,
    locks: &[&FileLock],
) -> fastgate_diag::Result<()> {
    let ran = writer(checkout, &["read-tree", "-m", "-u", from, to], None, locks)?;
    if ran.code == Some(0) {
        return Ok(());
    }
    Err(Diagnostic::error(
        &code::MERGE_CHECKOUT_DIRTY,
        format!(
            "git would not move the files of {} from {} to {}: {}",
            checkout.display(),
            short(from),
            short(to),
            ran.stderr
        ),
    )
    .boxed())
}

/// How a ref transaction ended, judged from git's exit and, when git gave none, from the ref.
#[derive(Debug)]
pub(crate) enum Swap {
    /// The ref moved to the new commit.
    Done,
    /// A ref was not where the transaction expected it, so nothing moved.
    Stale,
    /// Git refused for another reason, such as a hook, and nothing moved.
    Failed(Box<Diagnostic>),
    /// Git ended with no answer and the ref holds neither commit, so whether it moved first
    /// cannot be told.
    Unknown(Option<String>),
}

/// One ref transaction: every `verify` ref must hold its commit, and the branch `update.0` moves
/// from `update.2` to `update.1`, all or nothing. Refs are named in full and never followed
/// through a symbolic ref.
pub(crate) fn transaction(
    dir: &Path,
    verify: &[(&str, &str)],
    update: (&str, &str, &str),
    locks: &[&FileLock],
) -> fastgate_diag::Result<Swap> {
    let (name, new, old) = update;
    let input = transaction_input(verify, update);
    let args = ["update-ref", "-m", "fastgate merge", "--stdin"];
    let ran = writer(dir, &args, Some(&input), locks);
    let code = ran.as_ref().ok().and_then(|ran| ran.code);
    if code == Some(0) {
        return Ok(Swap::Done);
    }
    if code.is_none() {
        // Git was killed, or its answer was lost: only the ref can say what happened, and a ref
        // that cannot be read says nothing.
        return Ok(match commit_of(dir, name) {
            Ok(Some(at)) if at == new => Swap::Done,
            Ok(Some(at)) if at == old => Swap::Failed(no_answer(name, new)),
            Ok(now) => Swap::Unknown(now),
            Err(_) => Swap::Unknown(None),
        });
    }
    for (name, commit) in verify.iter().copied().chain([(name, old)]) {
        if commit_of(dir, name)?.as_deref() != Some(commit) {
            return Ok(Swap::Stale);
        }
    }
    let said = ran.map(|ran| ran.stderr).unwrap_or_default();
    Ok(Swap::Failed(
        Diagnostic::error(
            &code::GIT_FAILED,
            format!("git would not move {name} to {}: {said}", short(new)),
        )
        .boxed(),
    ))
}

/// `update-ref --stdin` input for one transaction, every ref named as it is, never followed.
fn transaction_input(verify: &[(&str, &str)], (name, new, old): (&str, &str, &str)) -> String {
    let mut input = String::from("start\n");
    for (name, commit) in verify {
        input.push_str(&format!("option no-deref\nverify {name} {commit}\n"));
    }
    input.push_str(&format!(
        "option no-deref\nupdate {name} {new} {old}\nprepare\ncommit\n"
    ));
    input
}

fn no_answer(name: &str, new: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::GIT_FAILED,
        format!(
            "git ended without an answer while it moved {name} to {}, and the ref did not move",
            short(new)
        ),
    )
    .boxed()
}

/// Refuses a repository whose history git reads through replacement refs or a graft file, because
/// then the commits a landing checks are not the commits a ref points at.
pub(crate) fn require_real_history(dir: &Path, common: &Path) -> fastgate_diag::Result<()> {
    let ran = run_git(
        dir,
        &[
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "refs/replace/",
        ],
        &[],
    )?;
    let grafts = common.join("info").join("grafts");
    let replaced = !first_line(&ran.stdout).is_empty();
    let grafted = std::fs::metadata(&grafts).is_ok_and(|meta| meta.len() > 0);
    if !replaced && !grafted {
        return Ok(());
    }
    let what = if replaced {
        "replacement refs under refs/replace/ (`git replace`)".to_owned()
    } else {
        format!("a graft file, {}", grafts.display())
    };
    Err(Diagnostic::error(
        &code::MERGE_REPLACED_HISTORY,
        format!(
            "the repository has {what}, so git shows commits other than the ones the branches hold; a merge cannot check what lands, so remove them first"
        ),
    )
    .boxed())
}

/// The paths whose entry in `checkout`'s index differs from `commit`. It reads the index and
/// writes nothing.
pub(crate) fn staged(checkout: &Path, commit: &str) -> fastgate_diag::Result<Vec<String>> {
    let args = [
        "diff-index",
        "--cached",
        "--name-only",
        "-z",
        "--no-renames",
    ];
    let args = [&args[..], &["--ignore-submodules=none", commit, "--"]].concat();
    let listed = run_git(checkout, &args, &[])?.stdout;
    let names = listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty());
    Ok(names
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

/// Stages every change in `checkout`, untracked files that Git does not ignore included, and
/// returns the tree of its index.
pub(crate) fn stage_all(checkout: &Path, locks: &[&FileLock]) -> fastgate_diag::Result<String> {
    let staged = writer(checkout, &["add", "--all"], None, locks)?;
    if staged.code != Some(0) {
        return Err(Diagnostic::error(
            &code::GIT_FAILED,
            format!(
                "`git add --all` failed in {}: {}",
                checkout.display(),
                staged.stderr
            ),
        )
        .boxed());
    }
    Ok(first_line(&run_git(checkout, &["write-tree"], &[])?.stdout))
}

/// Runs a git command that writes: in its own process group, so an interrupt from the terminal
/// cannot stop it halfway, and holding `locks`, so it keeps them until it ends even when fastgate
/// dies first.
fn writer(
    dir: &Path,
    args: &[&str],
    input: Option<&str>,
    locks: &[&FileLock],
) -> fastgate_diag::Result<Ran> {
    let mut git = command(dir)?;
    git.args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    alone(&mut git);
    let started = |why: std::io::Error| {
        Diagnostic::error(
            &code::GIT_FAILED,
            format!("`git {}` could not start: {why}", args.join(" ")),
        )
        .boxed()
    };
    let child = holding(locks, || fastgate_base::launch::spawn(&mut git))
        .and_then(|spawned| spawned)
        .map_err(started)?;
    let out = feed(child, input).map_err(started)?;
    Ok(Ran {
        code: out.status.code(),
        stdout: out.stdout,
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    })
}

/// Writes `input` to the child's stdin, closes it, and waits for the child.
fn feed(
    mut child: std::process::Child,
    input: Option<&str>,
) -> std::io::Result<std::process::Output> {
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(input.as_bytes())?;
    }
    child.wait_with_output()
}

/// Runs `start` with every lock in `locks` passed on to the children it starts.
pub(crate) fn holding<R>(locks: &[&FileLock], start: impl FnOnce() -> R) -> std::io::Result<R> {
    match locks.split_first() {
        None => Ok(start()),
        Some((first, rest)) => first.shared_with_child(|| holding(rest, start))?,
    }
}

pub(crate) fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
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
