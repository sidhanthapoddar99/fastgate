//! What the run did to the tree itself. A name it made new is its own output, so a later call
//! about that exact name is not a question. A name it removed or changed that it
//! did not make depends on bytes or entries that are gone once the run ends, so no walk afterwards
//! can answer what the run saw.

use fastgate_observe::{Act, Kernel, Question, QuestionLog};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// What one call did to the tree, from its name, its flags and how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Asked about a name and changed nothing, a call that failed included.
    Asks,
    /// Made a new name: a folder, a node, a link, a socket, an exclusive create, or the new name of
    /// a rename or a hard link. Each of these fails when the name exists, except a rename, which
    /// replaces it.
    Makes,
    /// Removed, moved, linked or changed a name in place.
    Changes,
    /// Opened a file to write it without making it new.
    Writes,
}

/// Calls whose one path is a name they make.
const MAKERS: [&str; 7] = [
    "mkdir",
    "mkdirat",
    "mknod",
    "mknodat",
    "symlink",
    "symlinkat",
    "bind",
];

/// Calls that name an old name and then a new one, as two questions of one order.
const PAIRS: [&str; 5] = ["link", "linkat", "rename", "renameat", "renameat2"];

const WRITE_FLAGS: [&str; 5] = ["O_WRONLY", "O_RDWR", "O_TRUNC", "O_APPEND", "O_CREAT"];

pub(super) fn writes_bytes(question: &Question) -> bool {
    !question.flag("O_PATH")
        && ["O_WRONLY", "O_RDWR", "O_TRUNC", "O_APPEND"]
            .into_iter()
            .any(|flag| question.flag(flag))
}

/// The role of the call at `index`.
pub(crate) fn role(questions: &[Question], index: usize) -> Role {
    let question = &questions[index];
    if !question.outcome.is_ok() {
        return Role::Asks;
    }
    match question.act {
        Act::Change => change(questions, index),
        Act::Open if question.flag("O_PATH") => Role::Asks,
        Act::Open if question.flag("O_CREAT") && question.flag("O_EXCL") => Role::Makes,
        Act::Open if WRITE_FLAGS.iter().any(|flag| question.flag(flag)) => Role::Writes,
        _ => Role::Asks,
    }
}

fn change(questions: &[Question], index: usize) -> Role {
    let question = &questions[index];
    if MAKERS.contains(&question.call) {
        return Role::Makes;
    }
    let second = index > 0 && {
        let before = &questions[index - 1];
        before.order == question.order && before.call == question.call
    };
    if PAIRS.contains(&question.call)
        && second
        && (!question.call.starts_with("rename") || question.flag("RENAME_NOREPLACE"))
    {
        Role::Makes
    } else {
        Role::Changes
    }
}

/// The names one log's run made and changed, each with the order of the call that did it.
#[derive(Default)]
pub(crate) struct Changes {
    made: Vec<Made>,
    removed: Vec<(PathBuf, u64)>,
}

struct Made {
    path: PathBuf,
    order: u64,
    directory: bool,
}

impl Changes {
    pub fn of(log: &QuestionLog) -> Self {
        let mut changes = Self::default();
        let questions = log.questions();
        for (index, question) in questions.iter().enumerate() {
            match role(questions, index) {
                Role::Asks | Role::Writes => {}
                Role::Makes => changes.make(question),
                Role::Changes => {
                    if removes_name(question) {
                        changes.removed.extend(
                            names(question)
                                .into_iter()
                                .map(|name| (name, question.order)),
                        );
                    }
                }
            }
        }
        for output in log.outputs() {
            changes.make(output);
        }
        changes
    }

    fn make(&mut self, question: &Question) {
        let directory = matches!(question.call, "mkdir" | "mkdirat");
        let path = if directory {
            normal(&spelled(question))
        } else if question.act == Act::Open
            && !question.flag("O_TMPFILE")
            && let Some(Kernel::Path(path) | Kernel::Deleted(path)) = &question.kernel
        {
            normal(path)
        } else {
            return;
        };
        if plain(&path) {
            self.made.push(Made {
                path,
                order: question.order,
                directory,
            });
        }
    }

    /// Whether the run made this name before `order`. A new directory establishes no proof
    /// about the children a process might later place there.
    pub fn own(&self, path: &Path, order: u64, directory: bool) -> bool {
        if !plain(path) {
            return false;
        }
        let made = self
            .made
            .iter()
            .filter(|made| made.order < order && path == made.path && directory == made.directory)
            .map(|made| made.order)
            .max();
        made.is_some_and(|made| {
            !self.removed.iter().any(|(name, at)| {
                *at >= made && *at < order && (!plain(name) || path.starts_with(name))
            })
        })
    }

    /// The names the run made, by their absolute spelling or the kernel's name.
    pub fn made(&self) -> impl Iterator<Item = &Path> {
        self.made.iter().map(|made| made.path.as_path())
    }

    /// The last names of what the run made directly in the folder at `dir`.
    pub fn made_in<'c>(&'c self, dir: &'c Path) -> impl Iterator<Item = &'c OsStr> {
        self.made()
            .filter(move |name| name.parent() == Some(dir))
            .filter_map(Path::file_name)
    }
}

fn removes_name(question: &Question) -> bool {
    matches!(question.call, "rmdir" | "unlink" | "unlinkat") || question.call.starts_with("rename")
}

/// The path a call spelled, from where it started: its base directory and its path, with any
/// trailing slash kept. A call that names its descriptor itself names its base.
pub(crate) fn spelled(question: &Question) -> PathBuf {
    let base = question.base.directory();
    if question.path.as_os_str().is_empty() {
        base.to_owned()
    } else {
        base.join(&question.path)
    }
}

/// Every name a call named: its spelling without `.`, and the kernel's name for the descriptor it
/// returned.
pub(crate) fn names(question: &Question) -> Vec<PathBuf> {
    let mut names = vec![normal(&spelled(question))];
    if let Some(Kernel::Path(path) | Kernel::Deleted(path)) = &question.kernel {
        names.push(normal(path));
    }
    names
}

/// A path without its `.` components or trailing slash. `..` stays.
pub(crate) fn normal(path: &Path) -> PathBuf {
    path.components()
        .filter(|part| *part != Component::CurDir)
        .collect()
}

fn plain(path: &Path) -> bool {
    !path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
}
