//! Match Cargo's reported outputs to the exact retired compiler invocation that made them.

use super::layout::{Layout, cargo_name};
use fastgate_answer::{Kind, Root};
use fastgate_lint::{CargoArtifact, CargoInventory};
use fastgate_observe::{Act, CargoProgram, CargoProgramCall, Kernel, Question, QuestionLog};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

mod script;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Epoch(u64, u32);

impl Epoch {
    pub(super) fn of(call: &CargoProgramCall) -> Self {
        Self(call.exec_order, call.exec_pid)
    }

    pub(super) fn started(self) -> u64 {
        self.0
    }
}

pub(super) struct Compiled {
    pub layout: Layout,
    pub epoch: Epoch,
    pub inputs: BTreeSet<PathBuf>,
    pub sidecars: BTreeSet<PathBuf>,
    pub last_output: u64,
}

pub(super) struct Calls<'a> {
    pub log: &'a QuestionLog,
    programs: BTreeMap<(u64, u32), &'a CargoProgramCall>,
    paths: BTreeMap<PathBuf, Vec<&'a Question>>,
}

impl<'a> Calls<'a> {
    pub(super) fn of(log: &'a QuestionLog) -> Self {
        let mut paths = BTreeMap::<_, Vec<_>>::new();
        for question in log.questions().iter().chain(log.outputs()) {
            paths.entry(spelled(question)).or_default().push(question);
        }
        let programs = log
            .cargo_program_calls()
            .iter()
            .map(|call| ((call.order, call.pid), call))
            .collect();
        Self {
            log,
            programs,
            paths,
        }
    }

    pub(super) fn program(&self, question: &Question) -> Option<&CargoProgramCall> {
        self.programs.get(&(question.order, question.pid)).copied()
    }

    pub(super) fn on(&self, path: &Path) -> impl Iterator<Item = &'a Question> + '_ {
        self.paths.get(path).into_iter().flatten().copied()
    }

    fn compiler(&self, call: &Question) -> Option<Epoch> {
        let program = self.program(call)?;
        matches!(
            program.program,
            CargoProgram::ClippyDriver | CargoProgram::Rustc
        )
        .then(|| Epoch::of(program))
    }

    fn compiler_input(&self, epoch: Epoch, name: &Path) -> Option<PathBuf> {
        if fastgate_tree::forbidden(name) {
            return None;
        }
        let mut resolved = self.on(name).filter_map(|call| {
            if self.compiler(call) != Some(epoch) {
                return None;
            }
            let path = read_name(call)?;
            plain(path).then_some(path)
        });
        let path = resolved.next()?;
        resolved.all(|other| path == other).then(|| path.to_owned())
    }

    fn wrote(&self, path: &Path) -> Option<(Epoch, u64)> {
        let mut writer = None;
        for call in self.on(path).filter(|call| call.outcome.is_ok()) {
            if writer_open(call, path) || self.rename_destination(call) {
                let epoch = self.compiler(call)?;
                if writer.is_some_and(|(first, _)| first != epoch) {
                    return None;
                }
                writer = Some((epoch, call.order));
            }
        }
        writer
    }

    fn rename_destination(&self, call: &Question) -> bool {
        if call.act != Act::Change || !matches!(call.call, "rename" | "renameat" | "renameat2") {
            return false;
        }
        let Some(index) = self
            .log
            .questions()
            .iter()
            .position(|known| std::ptr::eq(known, call))
        else {
            return false;
        };
        let Some(source) = index
            .checked_sub(1)
            .and_then(|index| self.log.questions().get(index))
        else {
            return false;
        };
        source.order == call.order
            && source.pid == call.pid
            && self.on(&spelled(source)).any(|before| {
                before.order < source.order
                    && before.outcome.is_ok()
                    && self.compiler(before) == self.compiler(source)
                    && writer_open(before, &spelled(source))
            })
    }
}

impl Compiled {
    pub(super) fn prove(
        artifact: &CargoArtifact,
        inventory: &CargoInventory,
        calls: &Calls<'_>,
        target: &Root,
    ) -> Result<Self, &'static str> {
        if artifact.fresh != Some(false) || artifact.outputs.is_empty() {
            return Err("the Cargo unit did not prove a new build");
        }
        let layout = artifact_layout(artifact, inventory).ok_or("unrecognized output layout")?;
        let mut compiled = None::<Self>;
        for output in &artifact.outputs {
            let path = output
                .strip_prefix(&inventory.target_dir)
                .map_err(|_| "output outside declared target")?;
            let output_stamp = target
                .stat(path)
                .map_err(|_| "output could not be pinned")?;
            if output_stamp.kind() != Kind::File {
                return Err("compiler output is not regular");
            }
            let sidecar = sidecar(output).ok_or("output has no recognized dep-info name")?;
            let written = if artifact.target.kind.as_slice() == ["custom-build"] {
                calls.linked_script(output, target, path, output_stamp)
            } else {
                calls.wrote(output)
            };
            let (epoch, order) = written.ok_or("no verified compiler produced the exact output")?;
            let (sidecar_epoch, dep_order) = calls
                .wrote(&sidecar)
                .ok_or("no verified compiler produced the dep-info")?;
            if epoch != sidecar_epoch {
                return Err("the output and dep-info came from different compiler invocations");
            }
            let entry = compiled.get_or_insert_with(|| Self {
                layout: layout.clone(),
                epoch,
                inputs: BTreeSet::new(),
                sidecars: BTreeSet::new(),
                last_output: 0,
            });
            if entry.epoch != epoch {
                return Err("the outputs came from different compiler invocations");
            }
            entry.inputs.extend(
                dependencies(target, inventory, &sidecar)
                    .ok_or("dep-info could not be verified")?,
            );
            entry.sidecars.insert(sidecar);
            entry.last_output = entry.last_output.max(order.max(dep_order));
        }
        let mut compiled = compiled.ok_or("no attributed compiler")?;
        compiled.inputs = compiled
            .inputs
            .iter()
            .map(|name| calls.compiler_input(compiled.epoch, name))
            .collect::<Option<_>>()
            .ok_or("the compiler trace did not read every dep-info input")?;
        compiled
            .inputs
            .contains(&artifact.target.source)
            .then_some(compiled)
            .ok_or("the compiler trace did not read the Cargo target source")
    }
}

pub(super) fn unique_rebuild<'a>(
    inventory: &'a CargoInventory,
    output: &Path,
) -> Option<&'a CargoArtifact> {
    let owner = unique_owner(inventory, |artifact| {
        artifact.outputs.iter().any(|path| path == output)
    })?;
    artifact_layout(owner, inventory)?
        .owns_compiler_output(output)
        .then_some(owner)
}

pub(super) fn unique_sidecar_rebuild<'a>(
    inventory: &'a CargoInventory,
    output: &Path,
) -> Option<&'a CargoArtifact> {
    let matches = |path: &Path| sidecar(path).as_deref() == Some(output);
    let owner = unique_owner(inventory, |artifact| {
        artifact.outputs.iter().any(|path| matches(path))
    })?;
    let layout = artifact_layout(owner, inventory)?;
    owner
        .outputs
        .iter()
        .any(|path| matches(path) && layout.owns_compiler_output(path))
        .then_some(owner)
}

pub(super) fn unique_fingerprint_rebuild<'a>(
    inventory: &'a CargoInventory,
    path: &Path,
) -> Option<&'a CargoArtifact> {
    unique_owner(inventory, |artifact| {
        artifact_layout(artifact, inventory)
            .is_some_and(|layout| layout.owns_fingerprint_output(path))
    })
}

fn unique_owner(
    inventory: &CargoInventory,
    owns: impl Fn(&CargoArtifact) -> bool,
) -> Option<&CargoArtifact> {
    // A proc macro runs inside rustc. Its old-output probes cannot be attributed
    // to the compiler's own output housekeeping.
    if inventory
        .artifacts
        .iter()
        .any(|artifact| artifact.target.kind.iter().any(|kind| kind == "proc-macro"))
    {
        return None;
    }
    let mut owners = inventory.artifacts.iter().filter(|artifact| owns(artifact));
    let owner = owners.next()?;
    (owner.fresh == Some(false) && owners.next().is_none()).then_some(owner)
}

pub(super) fn artifact_layout(
    artifact: &CargoArtifact,
    inventory: &CargoInventory,
) -> Option<Layout> {
    let (registry, package) = artifact.package_id.rsplit_once('#')?;
    let name = if let Some((name, _)) = package.rsplit_once('@') {
        name
    } else if registry.starts_with("path+") {
        artifact.manifest_path.parent()?.file_name()?.to_str()?
    } else {
        package
    };
    let [kind] = artifact.target.kind.as_slice() else {
        return None;
    };
    cargo_name(name).then_some(())?;
    Layout::of(
        &inventory.target_dir,
        name,
        &artifact.target.name,
        kind,
        artifact.profile.test,
        &artifact.outputs,
    )
}

pub(super) fn sidecar(output: &Path) -> Option<PathBuf> {
    let stem = output.file_stem()?.to_str()?;
    let stem = match output.extension().and_then(|extension| extension.to_str()) {
        Some("rmeta" | "rlib" | "so" | "a") => stem.strip_prefix("lib").unwrap_or(stem),
        None => stem,
        _ => return None,
    };
    Some(output.with_file_name(format!("{stem}.d")))
}

fn dependencies(
    target: &Root,
    inventory: &CargoInventory,
    path: &Path,
) -> Option<BTreeSet<PathBuf>> {
    let path = path.strip_prefix(&inventory.target_dir).ok()?;
    let stamp = target.stat(path).ok()?;
    let inputs = target
        .inspect(path, stamp, false, |file| {
            fastgate_observe::rustc_dep_info_file(file, &inventory.workspace)
        })
        .ok()?
        .ok()?;
    Some(inputs.paths)
}

pub(super) fn spelled(call: &Question) -> PathBuf {
    if call.path.as_os_str().is_empty() {
        call.base.directory().to_owned()
    } else {
        call.base.directory().join(&call.path)
    }
}

pub(super) fn read_name(call: &Question) -> Option<&Path> {
    match &call.kernel {
        Some(Kernel::Path(path))
            if call.act == Act::Open
                && call.outcome.is_ok()
                && call.flag("O_RDONLY")
                && !call.flag("O_DIRECTORY")
                && !call.flag("O_PATH") =>
        {
            Some(path)
        }
        _ => None,
    }
}

pub(super) fn read_open(call: &Question, path: &Path) -> bool {
    read_name(call) == Some(path)
}

fn writer_open(call: &Question, path: &Path) -> bool {
    call.act == Act::Open
        && (call.flag("O_TRUNC") || call.flag("O_CREAT") && call.flag("O_EXCL"))
        && (call.flag("O_RDWR") || call.flag("O_WRONLY"))
        && !call.flag("O_PATH")
        && matches!(&call.kernel, Some(Kernel::Path(actual)) if actual == path)
}

fn plain(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::RootDir | Component::Normal(_)))
        && !fastgate_tree::forbidden(path)
}

#[cfg(test)]
mod tests;
