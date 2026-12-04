//! Projects only operations on the pinned Cargo executable's own bookkeeping.

use super::{Act, Kernel, Question, target};
use crate::cargo::{Effect, NAMES, Program, can_move_directory, can_replace_entry};
use crate::{
    CargoBookkeeping, CargoHomeWitness, CargoProgramCall, CargoScriptEpoch, CargoScripts,
    ColdCargoMount,
};
use fastgate_process::process::capture::RecordedLaunchFacts;
use std::collections::BTreeMap;
use std::path::Path;

mod build_scripts;
pub(super) mod compiler_outputs;
pub(super) mod fingerprints;
pub(super) mod writable;

pub(super) struct Bookkeeping {
    paths: CargoBookkeeping,
    started: bool,
    streaming_helper: Option<u32>,
    streaming_payload: Option<u32>,
    active: BTreeMap<u32, Active>,
    effects: [Effect; NAMES.len()],
    writable: writable::Writable,
    fingerprints: Option<fingerprints::Fingerprints>,
    compiler_outputs: Option<compiler_outputs::CompilerOutputs>,
    scripts: Option<build_scripts::Recorder>,
}

const SCRIPT_WRITE: &str =
    "a Cargo build script wrote outside its declared outputs and private scratch";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Active {
    Launcher,
    Producer(Actor),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Actor {
    program: Program,
    exec_order: u64,
    exec_pid: u32,
}

impl Actor {
    fn call(self, order: u64, pid: u32) -> CargoProgramCall {
        CargoProgramCall {
            order,
            pid,
            program: self.program,
            exec_order: self.exec_order,
            exec_pid: self.exec_pid,
        }
    }
}

impl Bookkeeping {
    pub(super) fn new(mut paths: CargoBookkeeping) -> Self {
        let effects = paths.effects();
        let (outputs, fingerprints) = std::mem::take(&mut paths.fingerprints)
            .into_iter()
            .partition(|(path, _)| crate::cargo::is_compiler_output(path));
        let fingerprints = fingerprints::Fingerprints::new(paths.scratch.clone(), fingerprints);
        let compiler_outputs =
            compiler_outputs::CompilerOutputs::new(paths.scratch.clone(), outputs);
        let scripts = paths
            .script_target
            .clone()
            .map(build_scripts::Recorder::new);
        Self {
            paths,
            started: false,
            streaming_helper: None,
            streaming_payload: None,
            active: BTreeMap::new(),
            effects,
            writable: writable::Writable::default(),
            fingerprints,
            compiler_outputs,
            scripts,
        }
    }

    pub(super) fn inherit(&mut self, parent: u32, child: u32, share_files: bool) {
        if let Some(scripts) = &mut self.scripts {
            scripts.inherit(parent, child);
        }
        if let Some(fingerprints) = &mut self.fingerprints {
            fingerprints.born(parent, child, share_files);
        }
        if let Some(outputs) = &mut self.compiler_outputs {
            outputs.born(parent, child, share_files);
        }
        if let Some(&program) = self.active.get(&parent) {
            self.active.insert(child, program);
        }
    }

    pub(super) fn exit(&mut self, pid: u32) {
        if let Some(scripts) = &mut self.scripts {
            scripts.exit(pid);
        }
        self.active.remove(&pid);
        self.leave_descriptors(pid);
    }

    fn leave_descriptors(&mut self, pid: u32) {
        if let Some(fingerprints) = &mut self.fingerprints {
            fingerprints.leave(pid);
        }
        if let Some(outputs) = &mut self.compiler_outputs {
            outputs.leave(pid);
        }
    }

    pub(super) fn compiler_artifacts(
        &mut self,
    ) -> (
        Vec<crate::CargoOutputReplacement>,
        Vec<crate::CargoCompilerOverwrite>,
    ) {
        let trusted = self
            .paths
            .trusted_cargo_target
            .as_ref()
            .and_then(|target| target.verified());
        self.compiler_outputs
            .take()
            .map_or_else(Default::default, |outputs| outputs.finish(trusted))
    }

    pub(super) fn fingerprint_rewrites(&mut self) -> Vec<crate::CargoFingerprintRewrite> {
        let trusted = self
            .paths
            .trusted_cargo_target
            .as_ref()
            .and_then(|target| target.verified());
        self.fingerprints
            .take()
            .map_or_else(Vec::new, |fingerprints| fingerprints.finish(trusted))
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
        self.actor(pid)
            .is_some_and(|actor| actor.program == Program::Cargo)
    }

    pub(super) fn producer(&self, pid: u32) -> bool {
        self.actor(pid).is_some()
    }

    pub(super) fn program_call(&self, call: &Question) -> Option<CargoProgramCall> {
        Some(self.actor(call.pid)?.call(call.order, call.pid))
    }

    pub(super) fn script_call(&mut self, order: u64, pid: u32) {
        if let Some(scripts) = &mut self.scripts {
            scripts.call(order, pid);
        }
    }

    pub(super) fn script_exec_arguments(
        &mut self,
        epoch: CargoScriptEpoch,
        checkout: &Path,
        argv: &str,
        envp: &str,
    ) {
        let actor = self.actor(epoch.pid);
        if let Some(scripts) = &mut self.scripts {
            scripts.exec_arguments(epoch, actor, checkout, argv, envp);
        }
    }

    pub(super) fn scripts(&mut self) -> Option<CargoScripts> {
        Some(self.scripts.take()?.finish())
    }

    pub(super) fn accepts_script_path_write(
        &self,
        call: &Question,
        scratch: Option<&Path>,
    ) -> bool {
        self.scripts
            .as_ref()
            .is_none_or(|scripts| scripts.accepts_path_write(call, scratch))
    }

    pub(super) fn script_descriptor_write(
        trace: &mut crate::trace::Parsed,
        pid: u32,
        name: &str,
        args: &[&str],
        result: &str,
    ) {
        if super::Outcome::parse(result).is_some_and(|outcome| outcome.is_ok())
            && let Some(asked) = trace.questions.as_mut()
            && let Some(scripts) = asked
                .cargo
                .as_mut()
                .and_then(|cargo| cargo.scripts.as_mut())
            && !scripts.descriptor_write(
                pid,
                name,
                args,
                (trace.call_start as u64, trace.at as u64),
                asked.scratch_evidence.root.as_deref(),
            )
        {
            trace
                .faults
                .insert(crate::Unkeyable::UnsupportedOperation(format!(
                    "{SCRIPT_WRITE}: {name}"
                )));
        }
    }

    pub(super) fn script_path_write(trace: &mut crate::trace::Parsed, call: &Question) {
        if let Some(asked) = trace.questions.as_ref()
            && asked.cargo.as_ref().is_some_and(|cargo| {
                !cargo.accepts_script_path_write(call, asked.scratch_evidence.root.as_deref())
            })
        {
            trace
                .faults
                .insert(crate::Unkeyable::UnsupportedOperation(format!(
                    "{SCRIPT_WRITE}: {} {}",
                    call.call,
                    target(call).display()
                )));
        }
    }

    fn actor(&self, pid: u32) -> Option<Actor> {
        match self.active.get(&pid) {
            Some(Active::Producer(actor)) => Some(*actor),
            _ => None,
        }
    }

    pub(super) fn writable_input(&mut self, call: &Question, path: &Path) -> bool {
        self.is_cargo(call.pid) && self.writable.open(call, path)
    }

    pub(super) fn mark_writable_inputs(&self, questions: &mut [Question]) -> bool {
        self.writable.mark(questions)
    }

    fn exec(&mut self, pid: u32, order: u64, path: &Path) {
        let preceding = self.actor(pid);
        if let Some(scripts) = &mut self.scripts {
            scripts.entered(CargoScriptEpoch { order, pid }, path, preceding);
        }
        self.leave_descriptors(pid);
        let first = !std::mem::replace(&mut self.started, true);
        let same_helper = self.streaming_helper == Some(pid);
        if same_helper {
            self.streaming_helper = None;
        }
        let prior = self.active.remove(&pid);
        let program = self.paths.programs.matching(path);
        let image = |program| {
            Active::Producer(Actor {
                program,
                exec_order: order,
                exec_pid: pid,
            })
        };
        let active = match prior {
            Some(Active::Producer(_)) => program.map(image),
            _ if program == Some(Program::Cargo) && (first || prior == Some(Active::Launcher)) => {
                Some(image(Program::Cargo))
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
        if let Some(trusted) = &mut self.paths.trusted_cargo_target {
            trusted.observe_topology(call, &path);
        }
        if call.act == Act::Exec && call.outcome.is_ok() {
            self.exec(call.pid, call.order, &path);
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
