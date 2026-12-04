//! Projects only operations on the pinned Cargo executable's own bookkeeping.

use super::{Act, Kernel, Question, target};
use crate::cargo::{Effect, NAMES, Program, can_move_directory, can_replace_entry};
use crate::{CargoBookkeeping, CargoHomeWitness, ColdCargoMount};
use fastgate_process::process::capture::RecordedLaunchFacts;
use std::collections::BTreeMap;
use std::path::Path;

pub(super) mod writable;

pub(super) struct Bookkeeping {
    paths: CargoBookkeeping,
    started: bool,
    streaming_helper: Option<u32>,
    streaming_payload: Option<u32>,
    active: BTreeMap<u32, Active>,
    effects: [Effect; NAMES.len()],
    writable: writable::Writable,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Active {
    Launcher,
    Producer(Program),
}

impl Bookkeeping {
    pub(super) fn new(paths: CargoBookkeeping) -> Self {
        let effects = paths.effects();
        Self {
            paths,
            started: false,
            streaming_helper: None,
            streaming_payload: None,
            active: BTreeMap::new(),
            effects,
            writable: writable::Writable::default(),
        }
    }

    pub(super) fn inherit(&mut self, parent: u32, child: u32) {
        if let Some(&program) = self.active.get(&parent) {
            self.active.insert(child, program);
        }
    }

    pub(super) fn accept_filesystem_query(&mut self, call: &Question, path: &Path) -> bool {
        if !self.is_cargo(call.pid) || !self.paths.owns_filesystem_path(path) {
            return false;
        }
        if let Some(mount) = &mut self.paths.cold_mount
            && (path == mount.target() || self.paths.build_locks.created(path))
        {
            mount.record_call(call.order, call.pid);
        }
        true
    }

    pub(super) fn cold_mount(&self) -> Option<ColdCargoMount> {
        self.paths.cold_mount.clone()
    }

    fn is_cargo(&self, pid: u32) -> bool {
        self.active.get(&pid) == Some(&Active::Producer(Program::Cargo))
    }

    pub(super) fn producer(&self, pid: u32) -> bool {
        matches!(self.active.get(&pid), Some(Active::Producer(_)))
    }

    pub(super) fn writable_input(&mut self, call: &Question, path: &Path) -> bool {
        self.is_cargo(call.pid) && self.writable.open(call, path)
    }

    pub(super) fn mark_writable_inputs(&self, questions: &mut [Question]) -> bool {
        self.writable.mark(questions)
    }

    fn exec(&mut self, pid: u32, path: &Path) {
        let first = !std::mem::replace(&mut self.started, true);
        let same_helper = self.streaming_helper == Some(pid);
        if same_helper {
            self.streaming_helper = None;
        }
        let prior = self.active.remove(&pid);
        let program = self.paths.programs.matching(path);
        let active = match prior {
            Some(Active::Producer(_)) => program.map(Active::Producer),
            _ if program == Some(Program::Cargo) && (first || prior == Some(Active::Launcher)) => {
                Some(Active::Producer(Program::Cargo))
            }
            None if first && path == self.paths.helper => {
                if self.paths.streaming_producer {
                    self.streaming_helper = Some(pid);
                }
                Some(Active::Launcher)
            }
            Some(Active::Launcher) if same_helper && path == self.paths.helper => {
                self.streaming_payload = Some(pid);
                Some(Active::Launcher)
            }
            _ => None,
        };
        if let Some(active) = active {
            self.active.insert(pid, active);
        }
    }

    pub(super) fn project(&mut self, call: &Question) -> bool {
        let path = target(call);
        if call.act == Act::Exec && call.outcome.is_ok() {
            self.exec(call.pid, &path);
            return false;
        }
        let cargo = self.is_cargo(call.pid);
        let producer = self.producer(call.pid);
        if let Some(mount) = &mut self.paths.cold_mount {
            mount.observe_topology(call, &path);
            if producer {
                mount.observe_setup(call, &path, cargo);
            }
        }
        if cargo && call.is_advisory_lock() {
            self.writable.lock(&path);
        }
        let index = self.paths.index(&path);
        self.home_aliases(call, &path, index);
        if self.paths.build_locks.project(call, &path, cargo) {
            return true;
        }
        index.is_some_and(|index| self.effects[index].project(call, &path, cargo, index < 2))
    }

    fn home_aliases(&mut self, call: &Question, path: &Path, exact: Option<usize>) {
        const ALIAS: &str = "a bookkeeping path was reached through an unverified alias";
        if let Some(Kernel::Path(actual) | Kernel::Deleted(actual)) = &call.kernel {
            if let Some(index) = self.paths.index(actual)
                && exact != Some(index)
            {
                self.effects[index].interfere(call, path, ALIAS);
            }
            return;
        }
        if !call.outcome.is_ok() || !can_replace_entry(call) {
            return;
        }
        let name = path.file_name();
        let home = &self.paths.home;
        if home.starts_with(path)
            || can_move_directory(call)
                && name.is_some()
                && home.ancestors().any(|parent| parent.file_name() == name)
        {
            for effect in &mut self.effects {
                effect.interfere(
                    call,
                    path,
                    "a recorded mutation may have replaced the Cargo home or an ancestor",
                );
            }
        } else if exact.is_none()
            && let Some(index) = NAMES.iter().position(|file| name == Some(file.as_ref()))
        {
            self.effects[index].interfere(call, path, ALIAS);
        }
    }

    pub(super) fn verify(
        &self,
        launch: Option<&RecordedLaunchFacts>,
    ) -> Result<Option<CargoHomeWitness>, String> {
        if self.streaming_payload.is_some_and(|pid| {
            launch.is_none_or(|facts| {
                facts.helper_pid() != pid
                    || facts.exact_streaming_payload() != Some(self.paths.helper.as_path())
            })
        }) {
            return Err("the measured streaming Cargo producer exec could not be verified".into());
        }
        let home = self.paths.verify(&self.effects)?;
        self.paths.build_locks.verify()?;
        Ok(home)
    }
}
