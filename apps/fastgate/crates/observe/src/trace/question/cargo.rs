//! Projects only operations on the pinned Cargo executable's own bookkeeping.

use super::{Act, Base, Kernel, Question, target};
use crate::CargoBookkeeping;
use crate::cargo::{Effect, NAMES};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) struct Bookkeeping {
    paths: CargoBookkeeping,
    started: bool,
    active: BTreeMap<u32, Program>,
    effects: [Effect; NAMES.len()],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Program {
    Launcher,
    Cargo,
    Clippy,
}

impl Bookkeeping {
    pub(super) fn new(paths: CargoBookkeeping) -> Self {
        Self {
            paths,
            started: false,
            active: BTreeMap::new(),
            effects: [Effect::default(); NAMES.len()],
        }
    }

    pub(super) fn inherit(&mut self, parent: u32, child: u32) {
        if let Some(&program) = self.active.get(&parent) {
            self.active.insert(child, program);
        }
    }

    pub(super) fn owns_filesystem_query(&self, call: &Question, path: &Path) -> bool {
        self.active.get(&call.pid) == Some(&Program::Cargo) && self.paths.owns_filesystem_path(path)
    }

    fn exec(&mut self, pid: u32, path: &Path) {
        let first = !std::mem::replace(&mut self.started, true);
        let prior = self.active.remove(&pid);
        let program = match prior {
            None if first && path == self.paths.helper && path != self.paths.cargo => {
                Program::Launcher
            }
            _ if path == self.paths.cargo && (first || prior.is_some()) => Program::Cargo,
            Some(Program::Cargo | Program::Clippy)
                if path == self.paths.clippy && self.paths.has_clippy() =>
            {
                Program::Clippy
            }
            _ => return,
        };
        self.active.insert(pid, program);
    }

    pub(super) fn project(&mut self, call: &Question) -> bool {
        let path = target(call);
        if call.act == Act::Exec && call.outcome.is_ok() {
            self.exec(call.pid, &path);
            return false;
        }
        if self.active.get(&call.pid) != Some(&Program::Cargo) {
            return false;
        }
        let Some(index) = self.paths.index(&path) else {
            return false;
        };
        let effect = &mut self.effects[index];
        let supported = match call.act {
            Act::Open => {
                !call.flag("O_PATH")
                    && !call.flag("O_DIRECTORY")
                    && !call.flag("O_TMPFILE")
                    && (!call.outcome.is_ok()
                        || matches!(&call.kernel, Some(Kernel::Path(actual)) if actual == &path))
            }
            Act::Stat => !call.is_access(),
            Act::Change => bookkeeping_change(call, index, effect),
            _ => false,
        };
        if supported && call.outcome.is_ok() {
            effect.present = true;
            effect.created |= call.act == Act::Open && call.flag("O_CREAT") && call.flag("O_EXCL");
            effect.removed |= matches!(call.call, "unlink" | "unlinkat");
        }
        supported && (call.outcome.is_ok() || call.outcome.errno() == Some("ENOENT"))
    }

    pub(super) fn verified(&self) -> bool {
        self.paths.verify(&self.effects)
    }
}

fn bookkeeping_change(call: &Question, index: usize, effect: &Effect) -> bool {
    if index < 2 {
        // The lock coordinates Cargo's cache. Its name must already have been observed,
        // and retirement still checks that the bookkeeping inode did not change.
        return call.call == "flock"
            && call.outcome.is_ok()
            && matches!(call.base, Base::Descriptor(_))
            && call.path.as_os_str().is_empty()
            && effect.present;
    }
    match call.call {
        "ftruncate" | "ftruncate64" => effect.present,
        "unlink" | "unlinkat" => index > 2 && !call.flag("AT_REMOVEDIR"),
        _ => false,
    }
}
