//! Establish which recorded name changes could have reached a Cargo build namespace.

use crate::cargo_generated::{plain, spelled};
use fastgate_answer::{Kind, Refused, Root};
use fastgate_observe::{Act, Kernel, Question, QuestionLog};
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(in super::super) struct Namespace {
    changes: BTreeMap<PathBuf, Mutations>,
    aliases: BTreeSet<OsString>,
    foreign_children: BTreeSet<PathBuf>,
    foreign_alias: bool,
}

#[derive(Default)]
struct Mutations {
    mkdirs: u8,
    mkdir: Option<(u64, u32)>,
    removal: Option<(u64, u32)>,
    removals: u8,
    writers: BTreeSet<u32>,
    can_replace_with_alias: bool,
}

impl Namespace {
    pub(super) fn read(log: &QuestionLog, root: &Root, trace: &[&Question]) -> Option<Self> {
        let mut namespace = Self::default();
        let mut in_target = Vec::new();
        for call in trace
            .iter()
            .filter(|call| changes_name(call) && call.outcome.is_ok())
        {
            let path = spelled(call);
            if !plain(&path) || root.path().starts_with(&path) {
                return None;
            }
            if path.starts_with(root.path()) {
                namespace
                    .changes
                    .entry(path.clone())
                    .or_default()
                    .record(call);
                in_target.push(path);
            } else {
                // A different spelling of a parent may resolve inside the build namespace.
                namespace.aliases.insert(path.file_name()?.to_owned());
            }
        }
        namespace.mark_aliases(root, &in_target)?;
        namespace.expand_aliases(root.path(), &in_target)?;
        namespace.track_foreign_children(log, root, trace);
        Some(namespace)
    }

    fn mark_aliases(&mut self, root: &Root, paths: &[PathBuf]) -> Option<()> {
        let mut parents = BTreeMap::new();
        for path in paths {
            let parent = path.parent()?;
            let direct = parents
                .entry(parent)
                .or_insert_with(|| self.direct_parent(root, parent));
            if !*direct {
                self.aliases.insert(path.file_name()?.to_owned());
            }
        }
        Some(())
    }

    // A mutation through an ambiguous parent spelling can supply a different leaf.
    // Propagate this to other recorded mutations using that leaf as a parent in turn.
    fn expand_aliases(&mut self, root: &Path, paths: &[PathBuf]) -> Option<()> {
        let mut children: BTreeMap<&OsStr, Vec<&OsStr>> = BTreeMap::new();
        for path in paths {
            let relative = path.strip_prefix(root).ok()?;
            let name = relative.file_name()?;
            for parent in relative.ancestors().skip(1).filter_map(Path::file_name) {
                children.entry(parent).or_default().push(name);
            }
        }
        let mut pending: Vec<_> = self.aliases.iter().cloned().collect();
        while let Some(parent) = pending.pop() {
            for name in children.remove(parent.as_os_str()).into_iter().flatten() {
                if self.aliases.insert(name.to_owned()) {
                    pending.push(name.to_owned());
                }
            }
        }
        Some(())
    }

    fn direct_parent(&self, root: &Root, parent: &Path) -> bool {
        let Ok(relative) = parent.strip_prefix(root.path()) else {
            return false;
        };
        if parent
            .ancestors()
            .take_while(|path| *path != root.path())
            .any(|path| {
                self.changes
                    .get(path)
                    .is_some_and(|change| change.can_replace_with_alias)
            })
        {
            return false;
        }
        match root.stat(relative) {
            Ok(stamp) => stamp.kind() == Kind::Directory,
            Err(Refused::Errno(Errno::NOENT)) => self
                .changes
                .get(parent)
                .is_some_and(|change| change.mkdirs == 1),
            _ => false,
        }
    }

    fn track_foreign_children(&mut self, log: &QuestionLog, root: &Root, trace: &[&Question]) {
        for call in trace
            .iter()
            .filter(|call| call.outcome.is_ok() && !log.verified_cargo_call(call.order, call.pid))
        {
            if changes_name(call) {
                let path = spelled(call);
                if let Some(parent) = path.parent()
                    && parent.starts_with(root.path())
                    && !self.may_alias(parent)
                    && self.direct_parent(root, parent)
                {
                    self.foreign_children.insert(parent.to_owned());
                } else {
                    self.foreign_alias = true;
                }
            } else if call.act == Act::Open && call.flag("O_CREAT") && !call.flag("O_PATH") {
                self.foreign_create(root.path(), call);
            }
        }
    }

    fn foreign_create(&mut self, root: &Path, call: &Question) {
        match &call.kernel {
            Some(Kernel::Path(path) | Kernel::Deleted(path)) if plain(path) => {
                if let Some(parent) = path.parent().filter(|parent| parent.starts_with(root)) {
                    self.foreign_children.insert(parent.to_owned());
                }
            }
            _ => self.foreign_alias = true,
        }
    }

    pub(in super::super) fn owns_listing(&self, path: &Path) -> bool {
        !self.foreign_alias && !self.foreign_children.contains(path)
    }

    pub(in super::super) fn may_alias(&self, path: &Path) -> bool {
        path.ancestors()
            .filter_map(Path::file_name)
            .any(|name| self.aliases.contains(name))
    }

    pub(in super::super) fn stable_written_directory(
        &self,
        log: &QuestionLog,
        path: &Path,
    ) -> bool {
        !self.may_alias(path)
            && self.owns_listing(path)
            && path.ancestors().all(|dir| {
                self.changes.get(dir).is_none_or(|change| {
                    change.mkdirs <= 1
                        && change.writers.is_empty()
                        && change.mkdir.is_none_or(|(created, creator)| {
                            log.verified_cargo_call(created, creator)
                        })
                })
            })
    }

    pub(in super::super) fn directory_creation(&self, path: &Path) -> Option<(u64, u32)> {
        let changed = self.changes.get(path)?;
        (changed.mkdirs == 1 && changed.writers.is_empty()).then_some(changed.mkdir?)
    }

    pub(in super::super) fn made_then_removed(
        &self,
        path: &Path,
        made: (u64, u32),
        removed: (u64, u32),
    ) -> bool {
        self.changes.get(path).is_some_and(|change| {
            !change.can_replace_with_alias
                && change.mkdirs == 1
                && change.mkdir == Some(made)
                && change.removals == 1
                && change.removal == Some(removed)
        })
    }

    pub(in super::super) fn directory_lifetime(
        &self,
        log: &QuestionLog,
        path: &Path,
        call: (u64, u32),
    ) -> Option<bool> {
        let change = self.changes.get(path)?;
        let (created, creator) = change.mkdir?;
        if change.mkdirs != 1
            || created >= call.0
            || !log.verified_cargo_call(created, creator)
            || !change.valid_until(log, call)
            || self.may_alias(path)
            || !self.direct_ancestors(log, path, call)
        {
            return None;
        }
        Some(change.removal.is_some_and(|(removed, _)| call.0 < removed))
    }

    pub(in super::super) fn direct_ancestors(
        &self,
        log: &QuestionLog,
        path: &Path,
        call: (u64, u32),
    ) -> bool {
        path.ancestors().skip(1).all(|parent| {
            self.changes.get(parent).is_none_or(|change| {
                change.mkdir.is_none_or(|(created, _)| created < call.0)
                    && change.valid_until(log, call)
            })
        })
    }

    pub(in super::super) fn unchanged_file_name(&self, path: &Path) -> bool {
        !self.changes.contains_key(path)
    }

    pub(in super::super) fn proves_creation(
        &self,
        log: &QuestionLog,
        root: &Path,
        path: &Path,
        failed: &Question,
        (created, pid): (u64, u32),
    ) -> bool {
        if created <= failed.order || !log.verified_cargo_call(created, pid) || self.may_alias(path)
        {
            return false;
        }
        let mut at_existing_ancestor = false;
        let mut made_parent = false;
        for dir in path.ancestors().skip(1).take_while(|&dir| dir != root) {
            let change = self.changes.get(dir);
            if change.is_some_and(|change| change.mkdirs > 1 || !change.writers.is_empty()) {
                return false;
            }
            let later = change
                .and_then(|change| change.mkdir)
                .filter(|&(order, _)| order > failed.order);
            match later {
                Some((order, actor))
                    if !at_existing_ancestor
                        && log.verified_cargo_call(order, actor)
                        && order < created =>
                {
                    made_parent = true;
                }
                Some(_) => return false,
                None => at_existing_ancestor = true,
            }
        }
        !mkdir(failed) || made_parent
    }

    /// A unique mkdir and a nonreplaced chain mean a child could not have opened the same name
    /// under an earlier directory generation. A competing task must not have supplied the leaf.
    pub(super) fn proves_cross_task(&self, path: &Path, pid: u32) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        self.changes
            .get(parent)
            .is_some_and(|change| change.mkdirs == 1)
            && parent.ancestors().all(|dir| {
                self.changes
                    .get(dir)
                    .is_none_or(|change| change.mkdirs <= 1 && change.writers.is_empty())
            })
            && self
                .changes
                .get(path)
                .is_none_or(|change| change.writers.iter().all(|writer| *writer == pid))
    }
    pub(super) fn proves_rename_source(&self, source: &Path, call: &Question) -> bool {
        let Some(parent) = source.parent() else {
            return false;
        };
        self.changes
            .get(parent)
            .is_some_and(|change| change.mkdirs == 1)
            && parent.ancestors().all(|dir| {
                self.changes
                    .get(dir)
                    .is_none_or(|change| change.direct_until(call.order))
            })
            && self
                .changes
                .get(source)
                .is_some_and(|change| change.writers.iter().all(|&pid| pid == call.pid))
    }
}

impl Mutations {
    fn valid_until(&self, log: &QuestionLog, (order, actor): (u64, u32)) -> bool {
        if self.mkdirs > 1 || self.can_replace_with_alias {
            return false;
        }
        if self.writers.is_empty() {
            return true;
        }
        let (Some((created, creator)), Some((removed, remover))) = (self.mkdir, self.removal)
        else {
            return false;
        };
        self.removals == 1
            && log.verified_cargo_call(removed, remover)
            && (order < removed || removed < created && remover == creator && creator == actor)
    }

    fn direct_until(&self, order: u64) -> bool {
        if self.mkdirs > 1 || self.can_replace_with_alias {
            return false;
        }
        if self.writers.is_empty() {
            return true;
        }
        // A directory's creator may remove it after the completed rename vacated its leaf.
        matches!((self.mkdir, self.removal), (Some((_, creator)), Some((removed, remover)))
            if self.removals == 1 && creator == remover && removed > order)
    }

    fn record(&mut self, call: &Question) {
        if mkdir(call) {
            self.mkdirs = self.mkdirs.saturating_add(1);
            self.mkdir = Some((call.order, call.pid));
        } else {
            self.writers.insert(call.pid);
            if removes_directory(call) {
                self.removals = self.removals.saturating_add(1);
                self.removal = Some((call.order, call.pid));
            } else {
                self.can_replace_with_alias = true;
            }
        }
    }
}

fn mkdir(call: &Question) -> bool {
    call.act == Act::Change && matches!(call.call, "mkdir" | "mkdirat")
}

pub(in super::super) fn removes_directory(call: &Question) -> bool {
    call.call == "rmdir" || call.call == "unlinkat" && call.flag("AT_REMOVEDIR")
}

pub(super) fn changes_name(call: &Question) -> bool {
    call.act == Act::Change
        && matches!(
            call.call,
            "mkdir"
                | "mkdirat"
                | "rmdir"
                | "unlink"
                | "unlinkat"
                | "rename"
                | "renameat"
                | "renameat2"
                | "link"
                | "linkat"
                | "mknod"
                | "mknodat"
                | "symlink"
                | "symlinkat"
                | "bind"
        )
}

pub(super) fn simple_rename(from: &Question, to: &Question) -> bool {
    from.act == Act::Change
        && to.act == Act::Change
        && matches!(from.call, "rename" | "renameat" | "renameat2")
        && from.call == to.call
        && from.pid == to.pid
        && from.outcome.is_ok()
        && to.outcome.is_ok()
        && [from, to]
            .into_iter()
            .all(|call| matches!(call.flags.as_str(), "" | "0" | "RENAME_NOREPLACE"))
}
