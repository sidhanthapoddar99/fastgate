//! Replays the names made inside a verified empty lease directory. Only the recorder can
//! supply that starting state. No name under the directory is taken from the retired tree.

mod lookup;
mod outputs;
mod pairs;
mod replay;
use pairs::is_pair;

use super::changes::{Role, normal, spelled};
use super::{check_names, refuse_change};
use crate::Refusal;
use fastgate_answer::Kind;
use fastgate_observe::{Act, Base, Follow, Kernel, Question, QuestionLog};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(super) struct Scratch<'a> {
    log: &'a QuestionLog,
    root: &'a Path,
    nodes: BTreeMap<PathBuf, Node>,
}

#[derive(Clone)]
enum Made {
    File(u64),
    Directory,
    Symlink(PathBuf),
}

impl Made {
    fn kind(&self) -> Kind {
        match self {
            Self::File(_) => Kind::File,
            Self::Directory => Kind::Directory,
            Self::Symlink(_) => Kind::Link,
        }
    }
}

#[derive(Default)]
struct Node {
    made: Option<Made>,
    changed: Option<u64>,
    read: Option<u64>,
    previous_read: Option<u64>,
    listed: Option<u64>,
    children_changed: Option<u64>,
    used_as_cwd: bool,
}

pub(super) enum Handling {
    Ordinary,
    Output,
    External(Question),
}

impl<'a> Scratch<'a> {
    pub(super) fn of(log: &'a QuestionLog) -> Option<Self> {
        let root = log.private_scratch()?;
        let nodes = BTreeMap::from([(
            root.to_owned(),
            Node {
                made: Some(Made::Directory),
                ..Node::default()
            },
        )]);
        Some(Self { log, root, nodes })
    }

    pub(super) fn touches(&self, question: &Question) -> bool {
        self.reserves(&spelled(question))
            || kernel_path(question).is_some_and(|path| self.reserves(path))
    }

    fn reserves(&self, path: &Path) -> bool {
        path.starts_with(boundary(self.log, self.root))
    }

    fn control_directory(&self, question: &Question, path: &Path) -> Result<Handling, Refusal> {
        if !self.log.stable_private_scratch()
            && Some(normal(path).as_path()) == self.root.parent()
            && question.outcome.is_ok()
            && question.act == Act::Stat
            && !question.is_access()
        {
            Ok(Handling::Output)
        } else {
            Err(refused(question, path))
        }
    }

    pub(super) fn question(
        &mut self,
        question: &Question,
        role: Role,
    ) -> Result<Handling, Refusal> {
        if !self.touches(question) {
            return Ok(Handling::Ordinary);
        }
        let path = spelled(question);
        check_names(&super::changes::names(question))?;
        if !path.starts_with(self.root) {
            return self.control_directory(question, &path);
        }
        let outcome = self.locate(question, path)?;
        match outcome {
            lookup::Located::External(path) => self.external(question, role, path),
            lookup::Located::Local { path, object } => {
                self.local(question, &path, object)?;
                Ok(Handling::Output)
            }
        }
    }

    fn external(
        &self,
        question: &Question,
        role: Role,
        path: PathBuf,
    ) -> Result<Handling, Refusal> {
        check_names(std::slice::from_ref(&path))?;
        if self.reserves(&path) {
            return self.control_directory(question, &path);
        }
        if role != Role::Asks
            || question.act == Act::Change
            || question.act == Act::Open
                && question.outcome.is_ok()
                && !matches!(question.kernel, Some(Kernel::Path(_)))
        {
            return Err(refused(question, &path));
        }
        Ok(Handling::External(Question {
            path,
            base: Base::Root,
            ..question.clone()
        }))
    }

    fn local(
        &mut self,
        question: &Question,
        path: &Path,
        object: lookup::Object,
    ) -> Result<(), Refusal> {
        use lookup::Object::{Found, Missing, MissingParent, NotDirectory};
        if !question.outcome.is_ok() {
            return self.failed(question, path, object);
        }
        self.verify_open(question, path)?;
        match object {
            Missing => self.make(question, path),
            MissingParent | NotDirectory => Err(refused(question, path)),
            Found(kind) if question.act == Act::Change => self.change(question, path, kind),
            Found(kind) if local_read(question, kind) => self.use_output(question, path),
            Found(_) => Err(refused(question, path)),
        }
    }

    fn use_output(&mut self, question: &Question, path: &Path) -> Result<(), Refusal> {
        let node = self
            .nodes
            .get_mut(path)
            .ok_or_else(|| refused(question, path))?;
        if question.act == Act::List {
            let start = self.log.scratch_call_start(question.order);
            if node.children_changed.is_some_and(|at| at >= start) {
                return Err(refused(question, path));
            }
            node.listed = Some(question.order);
        }
        if question.act == Act::Chdir {
            node.used_as_cwd = true;
        }
        Ok(())
    }

    fn verify_open(&self, question: &Question, path: &Path) -> Result<(), Refusal> {
        if question.act != Act::Open {
            return Ok(());
        }
        let matches = if question.flag("O_TMPFILE") {
            matches!(&question.kernel, Some(Kernel::Deleted(file)) if normal(file).parent() == Some(path))
        } else {
            matches!(&question.kernel, Some(Kernel::Path(file)) if normal(file) == path)
        };
        if matches {
            Ok(())
        } else {
            Err(refused(question, path))
        }
    }

    fn make(&mut self, question: &Question, path: &Path) -> Result<(), Refusal> {
        let made = match (question.act, question.call) {
            (Act::Open, _) if creates_file(question) => Made::File(question.order),
            (Act::Change, "mkdir" | "mkdirat") => Made::Directory,
            (Act::Change, "symlink" | "symlinkat") => {
                let target = self
                    .log
                    .scratch_symlink(question.order)
                    .filter(|target| !target.as_os_str().is_empty())
                    .ok_or_else(|| refused(question, path))?;
                check_names(&[target.to_owned()])?;
                Made::Symlink(target.to_owned())
            }
            _ => return Err(refused(question, path)),
        };
        self.replace(question, path, Some(made))
    }

    fn change(&mut self, question: &Question, path: &Path, kind: Kind) -> Result<(), Refusal> {
        if path == self.root {
            return Err(refused(question, path));
        }
        match question.call {
            "rmdir" | "unlinkat" if kind == Kind::Directory && removals_directory(question) => {
                if self
                    .nodes
                    .range(path.to_owned()..)
                    .skip(1)
                    .take_while(|(entry, _)| entry.starts_with(path))
                    .any(|(_, node)| node.made.is_some())
                {
                    return Err(refused(question, path));
                }
                self.replace(question, path, None)
            }
            "unlink" | "unlinkat" if kind != Kind::Directory && !removals_directory(question) => {
                self.replace(question, path, None)
            }
            // These operations affect a proved output without changing its name or kind.
            "chmod" | "fchmod" | "fchmodat" | "fchmodat2" | "chown" | "fchown" | "fchownat"
            | "lchown" | "truncate" | "ftruncate" | "fallocate" | "utime" | "utimes"
            | "futimesat" | "utimensat" => Ok(()),
            _ => Err(refused(question, path)),
        }
    }

    fn failed(
        &self,
        question: &Question,
        path: &Path,
        object: lookup::Object,
    ) -> Result<(), Refusal> {
        use lookup::Object::{Found, Missing, MissingParent, NotDirectory};
        match (question.outcome.errno(), object) {
            (Some("ENOENT"), Missing | MissingParent)
            | (Some("ENOTDIR"), NotDirectory)
            | (Some("EISDIR"), Found(Kind::Directory))
                if question.act != Act::Exec =>
            {
                Ok(())
            }
            (Some("EEXIST"), Found(_))
                if (question.act == Act::Open && question.flag("O_EXCL"))
                    || matches!(question.call, "mkdir" | "mkdirat" | "symlink" | "symlinkat") =>
            {
                Ok(())
            }
            (Some("ENOTDIR"), Found(Kind::File | Kind::Link)) if question.flag("O_DIRECTORY") => {
                Ok(())
            }
            (Some("ELOOP"), Found(Kind::Link))
                if question.act == Act::Open && question.follow == Follow::NoFollow =>
            {
                Ok(())
            }
            (Some("EINVAL"), Found(Kind::File | Kind::Directory))
                if question.act == Act::ReadLink =>
            {
                Ok(())
            }
            _ => Err(refused(question, path)),
        }
    }

    fn replace(
        &mut self,
        question: &Question,
        path: &Path,
        made: Option<Made>,
    ) -> Result<(), Refusal> {
        let start = self.log.scratch_call_start(question.order);
        let node = self.nodes.entry(path.to_owned()).or_default();
        let previous = node
            .read
            .filter(|read| *read != question.order)
            .or(node.previous_read);
        if overlaps_earlier_call(previous, start, question.order)
            || node.used_as_cwd && node.made.is_none() && made.is_some()
        {
            return Err(refused(question, path));
        }
        node.changed = Some(question.order);
        node.made = made;
        if let Some(parent) = path.parent().and_then(|parent| self.nodes.get_mut(parent)) {
            if overlaps_earlier_call(parent.listed, start, question.order) {
                return Err(refused(question, path));
            }
            parent.children_changed = Some(question.order);
        }
        Ok(())
    }
}

fn overlaps_earlier_call(previous: Option<u64>, start: u64, end: u64) -> bool {
    previous.is_some_and(|order| (start..end).contains(&order))
}

fn creates_file(question: &Question) -> bool {
    question.flag("O_CREAT")
        && !question.flag("O_TMPFILE")
        && (question.flag("O_EXCL")
            || question.flag("O_WRONLY") && !question.flag("O_RDWR") && !question.flag("O_RDONLY"))
}

fn local_read(question: &Question, kind: Kind) -> bool {
    match question.act {
        Act::Open if question.flag("O_CREAT") && question.flag("O_EXCL") => false,
        Act::Open => match kind {
            Kind::Directory => {
                !super::changes::writes_bytes(question) || question.flag("O_TMPFILE")
            }
            Kind::File => !question.flag("O_DIRECTORY") && !question.flag("O_TMPFILE"),
            Kind::Link => {
                question.flag("O_PATH")
                    && question.follow == Follow::NoFollow
                    && !question.flag("O_DIRECTORY")
            }
            _ => false,
        },
        Act::Chdir | Act::List => kind == Kind::Directory,
        Act::ReadLink => kind == Kind::Link,
        Act::Stat => true,
        // A generated executable can name an interpreter the trace never opens itself.
        // Filesystem properties are not consequences of creating a name.
        Act::Exec | Act::FileSystem | Act::Attributes | Act::Change => false,
    }
}

pub(super) fn boundary<'a>(log: &QuestionLog, root: &'a Path) -> &'a Path {
    if log.stable_private_scratch() {
        root
    } else {
        root.parent().unwrap_or(root)
    }
}

fn removals_directory(question: &Question) -> bool {
    question.call == "rmdir" || question.flag("AT_REMOVEDIR")
}

fn kernel_path(question: &Question) -> Option<&Path> {
    match &question.kernel {
        Some(Kernel::Path(path) | Kernel::Deleted(path)) => Some(path),
        Some(Kernel::Object(_) | Kernel::FileSystem { .. }) | None => None,
    }
}

fn refused(question: &Question, path: &Path) -> Refusal {
    if question.act == Act::Change {
        refuse_change(question, path)
    } else {
        Refusal::Unanswered {
            order: question.order,
            call: question.call,
            path: path.to_owned(),
        }
    }
}
