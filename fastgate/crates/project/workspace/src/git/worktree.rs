//! A repository's worktrees, read from `git worktree list --porcelain -z`, and what a `--git` name
//! means among them, the branches and the commits.
//!
//! The `-z` form ends every field with a NUL and every record with one more, so a path may hold any
//! byte but NUL, a newline included, and still be read exactly.

mod lookup;
mod target;

use crate::git::run::{Ran, fail, git};
use crate::git::{Repo, git_path};
use fastgate_diag::{Diagnostic, codes};
use std::path::{Path, PathBuf};

pub use target::Target;

/// One worktree as Git lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// The worktree's folder as Git recorded it.
    pub path: PathBuf,
    /// The commit checked out, or `None` for a bare repository or a branch with no commit yet.
    pub head: Option<String>,
    /// The branch checked out, as a full ref such as `refs/heads/main`.
    pub branch: Option<String>,
    /// HEAD names a commit, not a branch.
    pub detached: bool,
    /// The repository's own folder, which has no work tree.
    pub bare: bool,
}

impl Worktree {
    /// Every worktree of the repository that holds `from`, the main one first. A folder outside
    /// Git is FG3001.
    pub fn list(from: &Path) -> fastgate_diag::Result<Vec<Self>> {
        let ran = git(from, &["worktree", "list", "--porcelain", "-z"], &[128])?;
        if ran.code != Some(0) {
            return Err(outside_git(from, "list the worktrees", &ran));
        }
        Self::parse(&ran.stdout)
    }

    /// The records of `git worktree list --porcelain -z`. Each starts with `worktree <path>`; the
    /// attributes Git may add later, and `locked` and `prunable` with their reasons, are skipped.
    /// Output that breaks the format is an error, never a partial list.
    pub fn parse(bytes: &[u8]) -> fastgate_diag::Result<Vec<Self>> {
        let body = bytes
            .strip_suffix(&[0])
            .ok_or_else(|| malformed("the list does not end with a NUL"))?;
        let mut list = Vec::new();
        let mut open: Option<Record> = None;
        for field in body.split(|byte| *byte == 0) {
            match (open.as_mut(), field) {
                (None, field) => open = Some(Record::start(field)?),
                (Some(_), []) => list.extend(open.take().map(Record::finish).transpose()?),
                (Some(record), field) => record.attribute(field)?,
            }
        }
        match (open, list.is_empty()) {
            (Some(_), _) => Err(malformed("the last record is not closed")),
            (None, true) => Err(malformed("it lists no worktree")),
            (None, false) => Ok(list),
        }
    }
}

impl Repo {
    /// Worktree paths registered with this repository, the main one first.
    pub fn worktrees(&self) -> fastgate_diag::Result<Vec<PathBuf>> {
        let listed = Worktree::list(&self.top)?;
        Ok(listed.into_iter().map(|worktree| worktree.path).collect())
    }
}

/// One record while its fields are read, with whether a `HEAD` field has been seen.
struct Record {
    worktree: Worktree,
    head_seen: bool,
}

impl Record {
    fn start(field: &[u8]) -> fastgate_diag::Result<Self> {
        let path = field
            .strip_prefix(b"worktree ")
            .filter(|path| !path.is_empty())
            .ok_or_else(|| malformed("a record does not start with `worktree <path>`"))?;
        Ok(Self {
            worktree: Worktree {
                path: git_path(path).map_err(|why| malformed(&format!("invalid path: {why}")))?,
                head: None,
                branch: None,
                detached: false,
                bare: false,
            },
            head_seen: false,
        })
    }

    fn attribute(&mut self, field: &[u8]) -> fastgate_diag::Result<()> {
        let (label, value) = match field.iter().position(|byte| *byte == b' ') {
            Some(at) => (&field[..at], Some(&field[at + 1..])),
            None => (field, None),
        };
        let w = &mut self.worktree;
        match (label, value) {
            (b"HEAD", Some(id)) if !self.head_seen => {
                self.head_seen = true;
                w.head = commit_id(id)?;
            }
            (b"branch", Some(name)) if w.branch.is_none() && !name.is_empty() => {
                let name = std::str::from_utf8(name)
                    .map_err(|_| malformed("a branch name is not UTF-8"))?;
                w.branch = Some(name.to_owned());
            }
            (b"detached", None) if !w.detached => w.detached = true,
            (b"bare", None) if !w.bare => w.bare = true,
            (b"HEAD" | b"branch" | b"detached" | b"bare", _) => {
                let label = String::from_utf8_lossy(label);
                return Err(malformed(&format!(
                    "a `{label}` field is repeated or malformed"
                )));
            }
            _ => {}
        }
        Ok(())
    }

    /// A bare repository has no HEAD here; a worktree has one and is on a branch or detached.
    /// Git lists a worktree whose HEAD it cannot read with the all-zero ID and neither; it stays
    /// listed with no head and no branch, so it never matches a branch or a commit, and one
    /// broken worktree hides none of the others.
    fn finish(self) -> fastgate_diag::Result<Worktree> {
        let w = &self.worktree;
        let unreadable = w.head.is_none() && w.branch.is_none() && !w.detached;
        let shaped = if w.bare {
            !self.head_seen && w.branch.is_none() && !w.detached
        } else {
            self.head_seen && (w.branch.is_some() != w.detached || unreadable)
        };
        if !shaped {
            let path = w.path.display();
            return Err(malformed(&format!(
                "the record for {path} has neither one branch nor one detached HEAD"
            )));
        }
        Ok(self.worktree)
    }
}

/// A full commit ID, SHA-1 or SHA-256, or `None` for the all-zero ID of a branch with no commit.
fn commit_id(id: &[u8]) -> fastgate_diag::Result<Option<String>> {
    let hex =
        matches!(id.len(), 40 | 64) && id.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !hex {
        return Err(malformed("a HEAD field is not a full commit ID"));
    }
    let id = String::from_utf8_lossy(id).into_owned();
    Ok((!id.bytes().all(|b| b == b'0')).then_some(id))
}

/// Git exits 128 from a folder it cannot read as a repository: FG3001 when no `.git` is at or
/// above it, else FG3004, as when a repository is opened.
fn outside_git(from: &Path, what: &str, ran: &Ran) -> Box<Diagnostic> {
    let code = if crate::git::in_a_checkout(from) {
        &codes::git::GIT_FAILED
    } else {
        &codes::git::NOT_A_REPO
    };
    let cause = format!("git cannot {what} from {}: {}", from.display(), ran.stderr);
    fail(code, cause)
}

fn malformed(why: &str) -> Box<Diagnostic> {
    fail(
        &codes::git::GIT_FAILED,
        format!("`git worktree list --porcelain -z` printed what fastgate cannot read: {why}"),
    )
}
