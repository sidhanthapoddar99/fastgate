//! What a `--git` name means: one worktree of this repository, a local branch, or a commit.

use super::Worktree;
use super::lookup::{self, Answer};
use crate::git::run::fail;
use fastgate_diag::{Diagnostic, codes};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// What a `--git` name resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// One of this repository's worktrees, by its canonical absolute path.
    Worktree(PathBuf),
    /// A local branch: its full ref, such as `refs/heads/main`, and the commit it names now.
    Branch { reference: String, commit: String },
    /// A commit, by its full ID.
    Commit(String),
}

impl Target {
    /// What `name` means from the folder `from`, which is inside the repository.
    ///
    /// - `worktree:<x>`, `branch:<x>` and `commit:<x>` say which kind is meant.
    /// - A name that is absolute or starts with `.` is a path, because no branch, tag or worktree
    ///   name can start so. It must be the top of one of this repository's worktrees once links are
    ///   resolved. A work tree of another repository, or a folder inside a worktree, is FG3011,
    ///   because gating it from here would not be the same as running inside it.
    /// - Any other name is tried as a worktree, by the last parts of its path as Git's own worktree
    ///   commands take them, as a local branch and as a commit. A name that is more than one of
    ///   them is FG3009, because each means other code; a name that is none is FG3010.
    ///
    /// At most two Git processes run: the worktree list and one batch of commit look-ups.
    pub fn resolve(from: &Path, name: &str) -> fastgate_diag::Result<Self> {
        if let Some(rest) = name.strip_prefix("worktree:") {
            return worktree(from, name, rest);
        }
        if let Some(rest) = name.strip_prefix("branch:") {
            return branch(from, name, rest);
        }
        if let Some(rest) = name.strip_prefix("commit:") {
            return commit(from, name, rest);
        }
        if is_path(name) {
            return at_path(from, name, name, &Worktree::list(from)?);
        }
        unmarked(from, name)
    }
}

impl Worktree {
    /// The folder of the one worktree of `from`'s repository that has the branch `name` checked
    /// out or whose path ends in `name`. A name that fits none is FG3010 and one that fits several
    /// is FG3009; both list the worktrees.
    pub fn named(from: &Path, name: &str) -> fastgate_diag::Result<PathBuf> {
        let listed = Self::list(from)?;
        let reference = format!("refs/heads/{name}");
        let by_folder = ending_in(&listed, name);
        let fits: Vec<&Self> = listed
            .iter()
            .filter(|w| w.branch.as_deref() == Some(&reference) || by_folder.contains(w))
            .collect();
        match fits.as_slice() {
            [one] => top(name, one),
            [] => Err(fail(
                &codes::git::UNKNOWN_TARGET,
                format!(
                    "no worktree has the branch or the folder name `{name}`; there are: {}",
                    shown(listed.iter().filter(|w| !w.bare))
                ),
            )),
            several => Err(fail(
                &codes::git::AMBIGUOUS_TARGET,
                format!(
                    "`{name}` fits {} worktrees: {}; name one by its folder with `--dir`",
                    several.len(),
                    shown(several.iter().copied())
                ),
            )),
        }
    }
}

/// Each worktree's folder and branch, in Git's order.
fn shown<'a>(worktrees: impl Iterator<Item = &'a Worktree>) -> String {
    let each = worktrees.map(|w| {
        let branch = w.branch.as_deref().unwrap_or("no branch");
        let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
        format!("{} ({branch})", w.path.display())
    });
    each.collect::<Vec<_>>().join(", ")
}

/// A name written as a path: from a root, such as `/repo` or, on Windows, `C:\repo`, or relative
/// to the current folder with a leading `.`.
fn is_path(name: &str) -> bool {
    Path::new(name).has_root() || name.starts_with('.')
}

fn worktree(from: &Path, name: &str, rest: &str) -> fastgate_diag::Result<Target> {
    let listed = Worktree::list(from)?;
    if is_path(rest) {
        return at_path(from, name, rest, &listed);
    }
    match ending_in(&listed, rest).as_slice() {
        [] => Err(unknown(name, "no worktree's path ends in it")),
        [one] => Ok(Target::Worktree(top(name, one)?)),
        several => Err(several_worktrees(name, several)),
    }
}

/// The full ref of the branch `short`, and the question that looks it up: none, when `short`
/// cannot be a branch name.
fn branch_ref(short: &str) -> (String, String) {
    let reference = format!("refs/heads/{short}");
    let asked = match lookup::branch_name(short) {
        true => reference.clone(),
        false => String::new(),
    };
    (reference, asked)
}

fn branch(from: &Path, name: &str, short: &str) -> fastgate_diag::Result<Target> {
    let (reference, asked) = branch_ref(short);
    match lookup::commits(from, &[asked])?.pop() {
        Some(Answer::Commit(commit)) => Ok(Target::Branch { reference, commit }),
        _ => Err(unknown(name, "it is no local branch")),
    }
}

fn commit(from: &Path, name: &str, revision: &str) -> fastgate_diag::Result<Target> {
    match lookup::commits(from, &[revision.to_owned()])?.pop() {
        Some(Answer::Commit(id)) => Ok(Target::Commit(id)),
        Some(Answer::Ambiguous) => Err(ambiguous(
            name,
            "several objects share that short ID; give more of it",
        )),
        _ => Err(unknown(name, "it names no commit")),
    }
}

/// A name with no prefix and no path form: a worktree, a local branch or a commit, and only one.
fn unmarked(from: &Path, name: &str) -> fastgate_diag::Result<Target> {
    let listed = Worktree::list(from)?;
    let (reference, as_branch) = branch_ref(name);
    let answers = lookup::commits(from, &[as_branch, name.to_owned()])?;
    let [branch, commit] =
        <[Answer; 2]>::try_from(answers).map_err(|_| unknown(name, "it could not be looked up"))?;
    match ending_in(&listed, name).as_slice() {
        [] => not_a_worktree(name, reference, branch, commit),
        [one] => match (branch, commit) {
            (Answer::Missing, Answer::Missing) => Ok(Target::Worktree(top(name, one)?)),
            (Answer::Missing, _) => Err(ambiguous(
                name,
                &format!(
                    "it is the worktree {} and names a commit; write `worktree:{name}` or `commit:{name}`",
                    one.path.display()
                ),
            )),
            _ => Err(ambiguous(
                name,
                &format!(
                    "it is the worktree {} and the branch {name}; write `worktree:{name}` or `branch:{name}`",
                    one.path.display()
                ),
            )),
        },
        several => Err(several_worktrees(name, several)),
    }
}

/// A name no worktree ends in: the branch it names, else the commit, but not a branch and a tag
/// or other ref of the same name at another commit.
fn not_a_worktree(
    name: &str,
    reference: String,
    branch: Answer,
    commit: Answer,
) -> fastgate_diag::Result<Target> {
    match (branch, commit) {
        (Answer::Commit(at), Answer::Commit(other)) if at != other => Err(ambiguous(
            name,
            &format!(
                "the branch {name} is at {at}, and Git reads the name as {other}; write `branch:{name}` or `commit:{other}`"
            ),
        )),
        (Answer::Commit(commit), _) => Ok(Target::Branch { reference, commit }),
        (_, Answer::Commit(id)) => Ok(Target::Commit(id)),
        (_, Answer::Ambiguous) => Err(ambiguous(
            name,
            "several objects share that short ID; give more of it",
        )),
        _ => Err(unknown(
            name,
            "no worktree's path ends in it, and it is no local branch or commit",
        )),
    }
}

/// The worktrees whose recorded path ends in the parts of `name`, as Git's own worktree commands
/// match a name: `slot-1` and `slots/slot-1` both name `/repo/slots/slot-1`.
fn ending_in<'a>(listed: &'a [Worktree], name: &str) -> Vec<&'a Worktree> {
    let tail = Path::new(name);
    let plain = tail
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if name.is_empty() || !plain {
        return Vec::new();
    }
    listed
        .iter()
        .filter(|w| !w.bare && w.path.ends_with(tail))
        .collect()
}

/// A path that must be the top of a listed worktree once links are resolved.
fn at_path(
    from: &Path,
    name: &str,
    given: &str,
    listed: &[Worktree],
) -> fastgate_diag::Result<Target> {
    let joined = from.join(given);
    let real = match fastgate_base::path::canonical(&joined) {
        Ok(real) => real,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(unknown(
                name,
                &format!("there is no folder at {}", joined.display()),
            ));
        }
        Err(e) => return Err(unreadable(&joined, &e)),
    };
    let tops: Vec<PathBuf> = listed
        .iter()
        .filter(|w| !w.bare)
        .filter_map(|w| fastgate_base::path::canonical(&w.path).ok())
        .collect();
    if tops.contains(&real) {
        return Ok(Target::Worktree(real));
    }
    Err(foreign(name, &real, &tops))
}

/// Why an existing folder is not one of the listed worktree tops.
fn foreign(name: &str, real: &Path, tops: &[PathBuf]) -> Box<Diagnostic> {
    let shown = real.display();
    let holder = tops
        .iter()
        .filter(|top| real.starts_with(top))
        .max_by_key(|top| top.components().count());
    let why = match holder {
        _ if real.join(".git").symlink_metadata().is_ok() => {
            format!("{shown} is a Git work tree that this repository does not list as a worktree")
        }
        Some(top) => format!(
            "{shown} is a folder inside the worktree {}, not its top",
            top.display()
        ),
        None => format!("{shown} is not one of this repository's worktrees"),
    };
    fail(&codes::git::FOREIGN_WORKTREE, format!("`{name}`: {why}"))
}

/// A listed worktree's folder, canonical and absolute.
fn top(name: &str, worktree: &Worktree) -> fastgate_diag::Result<PathBuf> {
    fastgate_base::path::canonical(&worktree.path).map_err(|e| match e.kind() {
        ErrorKind::NotFound => unknown(
            name,
            &format!(
                "it is the worktree listed at {}, but its folder is gone; `git worktree prune` removes it from the list",
                worktree.path.display()
            ),
        ),
        _ => unreadable(&worktree.path, &e),
    })
}

fn several_worktrees(name: &str, several: &[&Worktree]) -> Box<Diagnostic> {
    let paths: Vec<String> = several
        .iter()
        .map(|w| w.path.display().to_string())
        .collect();
    let why = format!(
        "the paths of {} worktrees end in it: {}; give more of the path",
        paths.len(),
        paths.join(", ")
    );
    ambiguous(name, &why)
}

fn unknown(name: &str, why: &str) -> Box<Diagnostic> {
    fail(
        &codes::git::UNKNOWN_TARGET,
        format!("`{name}` names nothing to gate: {why}"),
    )
}

fn ambiguous(name: &str, why: &str) -> Box<Diagnostic> {
    fail(
        &codes::git::AMBIGUOUS_TARGET,
        format!("`{name}` is ambiguous: {why}"),
    )
}

fn unreadable(path: &Path, e: &std::io::Error) -> Box<Diagnostic> {
    fail(
        &codes::git::GIT_FAILED,
        format!("could not resolve the folder {}: {e}", path.display()),
    )
}
