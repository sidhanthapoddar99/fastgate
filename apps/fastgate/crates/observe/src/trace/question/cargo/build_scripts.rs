//! Evidence recorded for one exact Cargo build-script process.

use super::super::{Act, Kernel, Question, plain, start, target};
use super::{Actor, Program};
use crate::trace::fields;

mod environment;
use crate::trace::writes;
use crate::{
    CargoScriptCall, CargoScriptEpoch, CargoScriptExec, CargoScriptFileWrite, CargoScriptRole,
    CargoScripts,
};
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

pub(super) struct Recorder {
    root: PathBuf,
    actors: BTreeMap<u32, CargoScriptEpoch>,
    execution_outputs: BTreeMap<CargoScriptEpoch, Option<PathBuf>>,
    linkers: BTreeMap<u32, CargoScriptEpoch>,
    evidence: CargoScripts,
}

impl Recorder {
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            actors: BTreeMap::new(),
            execution_outputs: BTreeMap::new(),
            linkers: BTreeMap::new(),
            evidence: CargoScripts::default(),
        }
    }

    pub(super) fn inherit(&mut self, parent: u32, child: u32) {
        if let Some(epoch) = self.actors.get(&parent).copied() {
            self.actors.insert(child, epoch);
        }
        if let Some(linker) = self.linkers.get(&parent).copied() {
            self.linkers.insert(child, linker);
        }
    }

    pub(super) fn exit(&mut self, pid: u32) {
        self.actors.remove(&pid);
        self.linkers.remove(&pid);
    }

    pub(super) fn entered(
        &mut self,
        epoch: CargoScriptEpoch,
        path: &Path,
        preceding: Option<Actor>,
    ) {
        self.linkers.remove(&epoch.pid);
        if let Some(owner) = self.actors.get(&epoch.pid)
            && !self.execution_outputs.contains_key(owner)
            && linker_path(path)
        {
            self.linkers.insert(epoch.pid, epoch);
        }
        if preceding.is_some_and(|actor| actor.program == Program::Cargo)
            && script_path(&self.root, path)
        {
            self.begin(epoch, CargoScriptRole::Execute, path.to_owned());
            self.execution_outputs.insert(epoch, None);
        }
    }

    pub(super) fn exec_arguments(
        &mut self,
        epoch: CargoScriptEpoch,
        actor: Option<Actor>,
        checkout: &Path,
        argv: &str,
        envp: &str,
    ) {
        let program = actor
            .filter(|actor| actor.exec_order == epoch.order && actor.exec_pid == epoch.pid)
            .map(|actor| actor.program);
        if let Some(exec) = self.evidence.execs.last_mut()
            && exec.epoch == epoch
            && exec.role == CargoScriptRole::Execute
        {
            exec.environment = environment::decode(envp, checkout);
            self.execution_outputs.insert(
                epoch,
                exec.environment
                    .as_ref()
                    .and_then(|env| env.out_dir.as_ref())
                    .filter(|out| out_directory(&self.root, out))
                    .cloned(),
            );
        } else if program == Some(Program::Cargo) {
            let digest = environment::decode(envp, checkout).map(|env| env.digest);
            self.evidence.cargo_environments.push((epoch, digest));
        } else if matches!(program, Some(Program::Rustc | Program::ClippyDriver))
            && let Some(out) = compiler_out(&self.root, argv)
        {
            self.begin(epoch, CargoScriptRole::Compile, out);
        }
    }

    pub(super) fn call(&mut self, order: u64, pid: u32) {
        if let Some(&epoch) = self.actors.get(&pid) {
            let call = CargoScriptCall {
                order,
                pid,
                epoch,
                linker: self.linkers.get(&pid).copied(),
            };
            if self.evidence.calls.last() != Some(&call) {
                self.evidence.calls.push(call);
            }
        }
    }

    pub(super) fn finish(self) -> CargoScripts {
        self.evidence
    }

    pub(super) fn accepts_path_write(&self, call: &Question, scratch: Option<&Path>) -> bool {
        if !call.outcome.is_ok() || call.is_advisory_lock() {
            return true;
        }
        if call.act != Act::Change
            && !(call.act == Act::Open && writes::opens_for_writing(&call.flags))
        {
            return true;
        }
        let Some(out) = self.execution_output(call.pid) else {
            return true;
        };
        let name = target(call);
        allowed(&name, out, scratch)
            && match &call.kernel {
                Some(Kernel::Path(actual) | Kernel::Deleted(actual)) => actual == &name,
                _ => call.act != Act::Open,
            }
    }

    pub(super) fn descriptor_write(
        &mut self,
        pid: u32,
        name: &str,
        args: &[&str],
        interval: (u64, u64),
        scratch: Option<&Path>,
    ) -> bool {
        let index = match name {
            "write" | "writev" | "pwrite64" | "pwritev" | "pwritev2" | "sendfile"
            | "sendfile64" => 0,
            "splice" | "copy_file_range" => 2,
            "mmap" | "mmap2" if shared_write(args) => 4,
            _ => return true,
        };
        let descriptor = args.get(index).and_then(|fd| start::named(fd));
        if let Some(Kernel::Path(path) | Kernel::Deleted(path)) = &descriptor
            && (path.starts_with(&self.root) || scratch.is_some_and(|root| path.starts_with(root)))
        {
            self.evidence.file_writes.push(CargoScriptFileWrite {
                start: interval.0,
                order: interval.1,
                pid,
                path: path.clone(),
                linker: self.linkers.get(&pid).copied(),
            });
        }
        let Some(out) = self.execution_output(pid) else {
            return true;
        };
        match descriptor {
            Some(Kernel::Path(path) | Kernel::Deleted(path)) => allowed(&path, out, scratch),
            Some(Kernel::Object(name)) => name.starts_with("pipe:[") && name.ends_with(']'),
            _ => false,
        }
    }

    fn execution_output(&self, pid: u32) -> Option<Option<&Path>> {
        self.execution_outputs
            .get(self.actors.get(&pid)?)
            .map(Option::as_deref)
    }

    fn begin(&mut self, epoch: CargoScriptEpoch, role: CargoScriptRole, path: PathBuf) {
        self.actors.insert(epoch.pid, epoch);
        self.evidence.execs.push(CargoScriptExec {
            epoch,
            role,
            path,
            environment: None,
        });
    }
}

fn linker_path(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some("ld" | "ld.bfd" | "ld.gold" | "ld.lld" | "rust-lld" | "mold")
    )
}

fn unit_dir(root: &Path, directory: &Path) -> bool {
    let Ok(label) = directory.strip_prefix(root) else {
        return false;
    };
    let parts: Vec<_> = label.components().collect();
    let [
        Component::Normal(profile),
        Component::Normal(build),
        Component::Normal(package),
        Component::Normal(hash),
    ] = parts.as_slice()
    else {
        return false;
    };
    build == &"build"
        && profile
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        && package
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && hash.len() == 16
        && hash
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn script_path(root: &Path, path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "build_script_build")
        && path.parent().is_some_and(|out| out_directory(root, out))
}

fn out_directory(root: &Path, out: &Path) -> bool {
    out.file_name().is_some_and(|name| name == "out")
        && out.parent().is_some_and(|unit| unit_dir(root, unit))
}

fn allowed(path: &Path, output: Option<&Path>, scratch: Option<&Path>) -> bool {
    let child = |parent: &Path| path != parent && path.starts_with(parent);
    plain(path)
        && (scratch.is_some_and(child)
            || output.is_some_and(|out| {
                child(out) || out.parent().is_some_and(|unit| child(&unit.join("run")))
            }))
}

fn shared_write(args: &[&str]) -> bool {
    let flag = |index: usize, value| {
        args.get(index)
            .is_some_and(|field| field.split('|').any(|flag| flag == value))
    };
    flag(2, "PROT_WRITE")
        && (flag(3, "MAP_SHARED") || flag(3, "MAP_SHARED_VALIDATE"))
        && !(flag(3, "MAP_ANONYMOUS") || flag(3, "MAP_ANON"))
}

fn compiler_out(root: &Path, argv: &str) -> Option<PathBuf> {
    let argv = fields::split(argv.strip_prefix('[')?.strip_suffix(']')?)?
        .into_iter()
        .map(fields::quoted)
        .collect::<Option<Vec<_>>>()?;
    let value = |key: &str| {
        let mut values = argv.windows(2).filter(|pair| pair[0] == key);
        let first = &values.next()?[1];
        values.next().is_none().then_some(first.as_str())
    };
    if value("--crate-name")? != "build_script_build" {
        return None;
    }
    let out = PathBuf::from(value("--out-dir")?);
    (out.file_name()? == "out" && unit_dir(root, out.parent()?)).then_some(out)
}
