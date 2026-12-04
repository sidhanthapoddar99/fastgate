//! Track each directory and file generation until a conflicting name change.

mod namespace;

use super::{CargoReplacementEvidence, file_open, plain, replacement::Candidates, spelled};
use fastgate_answer::{Root, Stamp};
use fastgate_observe::{Act, Kernel, Question, QuestionLog};
pub(super) use namespace::Namespace;
pub(super) use namespace::removes_directory;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) type OpenOrder = (u64, u32);

pub(super) struct Moved {
    pub(super) path: PathBuf,
    pub(super) opens: Vec<OpenOrder>,
    pub(super) at: OpenOrder,
}

pub(super) enum Entry {
    Directory(u32),
    Occupied,
    File(Generation),
    Removed(Generation, OpenOrder),
    Vacated(u64),
}

pub(super) struct Generation {
    pub(super) identity: u64,
    pub(super) creator: u32,
    pub(super) exclusive: bool,
    pub(super) opens: Vec<OpenOrder>,
    pub(super) earlier: Vec<Moved>,
    pub(super) replacement: Option<Box<Stamp>>,
}

impl Generation {
    fn holder(&self) -> u32 {
        self.earlier.last().map_or(self.creator, |prior| prior.at.1)
    }
}

#[derive(Default)]
pub(super) struct Replay(pub(super) BTreeMap<PathBuf, Entry>);

impl Replay {
    pub(super) fn read<'a>(
        log: &QuestionLog,
        root: &Root,
        replacements: &'a [CargoReplacementEvidence],
        ambiguous: &BTreeSet<&Path>,
    ) -> Option<(Self, Namespace, Candidates<'a>)> {
        let mut trace: Vec<_> = log.questions().iter().chain(log.outputs()).collect();
        trace.sort_by_key(|call| call.order);
        let namespace = Namespace::read(log, root, &trace)?;
        let candidates = Candidates::read(log, root, &trace, replacements, ambiguous);
        let mut replay = Self::default();
        for calls in trace.chunk_by(|a, b| a.order == b.order) {
            if let [from, to] = calls
                && replay.rename(log, root.path(), from, to, &namespace, &candidates)
            {
                continue;
            }
            for call in calls {
                replay.observe(log, root.path(), call, &namespace);
            }
        }
        replay.0.retain(|path, _| !namespace.may_alias(path));
        Some((replay, namespace, candidates))
    }

    fn observe(&mut self, log: &QuestionLog, root: &Path, call: &Question, namespace: &Namespace) {
        let path = spelled(call);
        if !call.outcome.is_ok() {
            if inside(root, &path) && call.outcome.errno() != Some("ENOENT") {
                self.0.entry(path).or_insert(Entry::Occupied);
            }
            return;
        }
        match call.act {
            Act::Open => self.open(root, path, call, namespace),
            Act::Change if inside(root, &path) => self.change(log, path, call, namespace),
            Act::ReadLink if inside(root, &path) => self.replace(path, Entry::Occupied),
            _ if inside(root, &path) => {
                self.0.entry(path).or_insert(Entry::Occupied);
            }
            _ => {}
        }
    }

    fn open(&mut self, root: &Path, path: PathBuf, call: &Question, namespace: &Namespace) {
        if let Some(Kernel::Path(actual) | Kernel::Deleted(actual)) = &call.kernel
            && actual != &path
            && inside(root, actual)
        {
            self.replace(actual.clone(), Entry::Occupied);
        }
        if !inside(root, &path) {
            return;
        }
        if file_open(call).is_none() {
            self.0.entry(path).or_insert(Entry::Occupied);
            return;
        }
        if let Some(known) = self.0.get_mut(&path) {
            if let Entry::File(file) = known
                && (file.holder() == call.pid || namespace.proves_cross_task(&path, file.holder()))
            {
                file.opens.push((call.order, call.pid));
            }
            return;
        }
        let entry = if call.flag("O_CREAT")
            && (call.flag("O_EXCL") || self.created_parent(&path, call, namespace))
        {
            Entry::File(Generation {
                identity: call.order,
                creator: call.pid,
                exclusive: call.flag("O_EXCL"),
                opens: vec![(call.order, call.pid)],
                earlier: Vec::new(),
                replacement: None,
            })
        } else {
            Entry::Occupied
        };
        self.0.insert(path, entry);
    }

    fn created_parent(&self, path: &Path, call: &Question, namespace: &Namespace) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        let Some(Entry::Directory(creator)) = self.0.get(parent) else {
            return false;
        };
        *creator == call.pid
            || call.flag("O_CREAT") && call.flag("O_EXCL")
            || namespace.proves_cross_task(path, call.pid)
    }

    fn change(&mut self, log: &QuestionLog, path: PathBuf, call: &Question, namespace: &Namespace) {
        match call.call {
            "mkdir" | "mkdirat" => self.replace(path, Entry::Directory(call.pid)),
            _ if namespace::removes_directory(call) => self.remove_dir(path),
            "unlink" | "unlinkat" => self.unlink(log, path, call, namespace),
            _ if namespace::changes_name(call) => self.replace(path, Entry::Occupied),
            _ => {}
        }
    }

    fn rename(
        &mut self,
        log: &QuestionLog,
        root: &Path,
        from: &Question,
        to: &Question,
        namespace: &Namespace,
        candidates: &Candidates<'_>,
    ) -> bool {
        let source = spelled(from);
        let destination = spelled(to);
        if !namespace::simple_rename(from, to)
            || !inside(root, &source)
            || !inside(root, &destination)
            || !self.owns_rename_source(log, namespace, &source, from)
        {
            return false;
        }
        let Some(Entry::File(file)) = self.0.get(&source) else {
            return false;
        };
        let replacement = candidates.rename_stamp(
            log,
            namespace,
            &source,
            &destination,
            (to.order, to.pid),
            file,
        );
        if replacement.is_none() && !self.vacant_destination(&destination, to, namespace) {
            return false;
        }
        let Some(Entry::File(mut file)) = self.0.remove(&source) else {
            return false;
        };
        file.replacement = replacement.map(Box::new).or(file.replacement);
        file.earlier.push(Moved {
            path: source.clone(),
            opens: std::mem::take(&mut file.opens),
            at: (to.order, to.pid),
        });
        self.0.insert(source, Entry::Vacated(file.identity));
        self.0.insert(destination, Entry::File(file));
        true
    }

    fn owns_rename_source(
        &self,
        log: &QuestionLog,
        namespace: &Namespace,
        source: &Path,
        call: &Question,
    ) -> bool {
        let Some(Entry::File(file)) = self.0.get(source) else {
            return false;
        };
        file.holder() == call.pid
            || log.verified_cargo_call(file.identity, file.creator)
                && log.verified_cargo_call(call.order, call.pid)
                && namespace.proves_rename_source(source, call)
    }

    fn vacant_destination(
        &self,
        destination: &Path,
        call: &Question,
        namespace: &Namespace,
    ) -> bool {
        !self.0.contains_key(destination)
            && (call.flag("RENAME_NOREPLACE") || self.created_parent(destination, call, namespace))
    }

    fn unlink(&mut self, log: &QuestionLog, path: PathBuf, call: &Question, namespace: &Namespace) {
        let next = match self.0.remove(&path) {
            Some(Entry::File(file))
                if file.holder() == call.pid
                    || log.verified_cargo_call(file.identity, file.creator)
                        && log.verified_cargo_call(call.order, call.pid)
                        && namespace.proves_rename_source(&path, call) =>
            {
                Entry::Removed(file, (call.order, call.pid))
            }
            _ => Entry::Occupied,
        };
        self.replace(path, next);
    }

    fn remove_dir(&mut self, path: PathBuf) {
        self.remove_children(&path, true);
        self.0.insert(path, Entry::Occupied);
    }

    fn replace(&mut self, path: PathBuf, entry: Entry) {
        self.remove_children(&path, false);
        self.0.insert(path, entry);
    }

    fn remove_children(&mut self, directory: &Path, keep_removed: bool) {
        let removed: Vec<_> = self
            .0
            .range(directory.to_owned()..)
            .take_while(|(path, _)| path.starts_with(directory))
            .filter(|(_, entry)| {
                !keep_removed || !matches!(entry, Entry::Removed(..) | Entry::Vacated(_))
            })
            .map(|(path, _)| path.clone())
            .collect();
        for path in removed {
            self.0.remove(&path);
        }
    }
}

fn inside(root: &Path, path: &Path) -> bool {
    path != root && path.starts_with(root) && plain(path)
}
