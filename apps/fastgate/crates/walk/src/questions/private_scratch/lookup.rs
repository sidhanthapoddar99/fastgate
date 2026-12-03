//! Resolves names in the traced directory, replacing its symlinks with their recorded targets.

use super::{Made, Scratch, refused};
use crate::Refusal;
use fastgate_answer::Kind;
use fastgate_observe::{Act, Follow, Question};
use std::{
    os::unix::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
};

const MAX_LINKS: usize = 40;

pub(super) enum Located {
    Local { path: PathBuf, object: Object },
    External(PathBuf),
}

#[derive(Clone, Copy)]
pub(super) enum Object {
    Found(Kind),
    Missing,
    MissingParent,
    NotDirectory,
}

enum Step {
    Local(PathBuf, Object),
    Follow(PathBuf),
}

impl Scratch<'_> {
    pub(super) fn locate(
        &mut self,
        question: &Question,
        mut path: PathBuf,
    ) -> Result<Located, Refusal> {
        let start = self.log.scratch_call_start(question.order);
        if start > question.order {
            return Err(refused(question, &path));
        }
        for _ in 0..=MAX_LINKS {
            let Ok(relative) = path.strip_prefix(self.root) else {
                return Ok(Located::External(path));
            };
            match self.components(question, start, relative, needs_directory(&path))? {
                Step::Local(path, object) => return Ok(Located::Local { path, object }),
                Step::Follow(next) => path = next,
            }
        }
        Err(refused(question, &path))
    }

    fn components(
        &mut self,
        question: &Question,
        start: u64,
        relative: &Path,
        directory: bool,
    ) -> Result<Step, Refusal> {
        let mut path = self.root.to_owned();
        let mut remaining = relative.components();
        while let Some(component) = remaining.next() {
            if component == Component::ParentDir {
                path.pop();
                if !path.starts_with(self.root) {
                    return Ok(Step::Follow(with_tail(
                        path,
                        remaining.as_path(),
                        directory,
                    )));
                }
                continue;
            }
            path.push(component.as_os_str());
            let last = remaining.as_path().as_os_str().is_empty();
            let node = self.nodes.entry(path.clone()).or_default();
            if node.changed.is_some_and(|changed| changed >= start) {
                return Err(refused(question, &path));
            }
            if node.read != Some(question.order) {
                node.previous_read = node.read.replace(question.order);
            }
            match &node.made {
                Some(Made::Directory) => {}
                Some(Made::Symlink(target)) if !last || follows_last(question, directory) => {
                    // The recorder can retain a chdir's spelling as the process's later cwd.
                    // A generated alias could then point somewhere else while the cwd is held.
                    if question.act == Act::Chdir {
                        return Err(refused(question, &path));
                    }
                    path.pop();
                    let next = with_tail(path.join(target), remaining.as_path(), directory);
                    return Ok(Step::Follow(next));
                }
                Some(made) if last && !directory => {
                    return Ok(Step::Local(path, Object::Found(made.kind())));
                }
                Some(_) => return Ok(Step::Local(path, Object::NotDirectory)),
                None if last => return Ok(Step::Local(path, Object::Missing)),
                None => return Ok(Step::Local(path, Object::MissingParent)),
            }
        }
        Ok(Step::Local(path, Object::Found(Kind::Directory)))
    }
}

fn follows_last(question: &Question, directory: bool) -> bool {
    (question.follow == Follow::Follow || directory)
        && !(question.flag("O_CREAT") && question.flag("O_EXCL"))
}

fn needs_directory(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    bytes.ends_with(b"/") || bytes.ends_with(b"/.")
}

fn with_tail(path: PathBuf, tail: &Path, directory: bool) -> PathBuf {
    let mut path = if tail.as_os_str().is_empty() {
        path
    } else {
        path.join(tail)
    };
    if directory {
        path.push(".");
    }
    path
}
