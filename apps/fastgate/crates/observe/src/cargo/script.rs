//! In-memory process evidence. No environment values travel with a question log.

use fastgate_tree::Digest;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CargoScriptEpoch {
    pub order: u64,
    pub pid: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CargoScriptRole {
    Compile,
    Execute,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoScriptExec {
    pub epoch: CargoScriptEpoch,
    pub role: CargoScriptRole,
    /// The exact compiled script for execution, or rustc's output directory for compilation.
    pub path: PathBuf,
    pub environment: Option<CargoScriptEnvironment>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoScriptEnvironment {
    pub digest: Digest,
    pub dependencies: Digest,
    pub out_dir: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CargoScriptCall {
    pub order: u64,
    pub pid: u32,
    pub epoch: CargoScriptEpoch,
    /// The linker image reached through this exact script compilation's process tree.
    pub linker: Option<CargoScriptEpoch>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoScriptFileWrite {
    pub start: u64,
    pub order: u64,
    pub pid: u32,
    pub path: PathBuf,
    pub linker: Option<CargoScriptEpoch>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CargoScripts {
    pub execs: Vec<CargoScriptExec>,
    pub calls: Vec<CargoScriptCall>,
    pub cargo_environments: Vec<(CargoScriptEpoch, Option<Digest>)>,
    pub file_writes: Vec<CargoScriptFileWrite>,
}

impl CargoScripts {
    /// All measured Cargo image launches must have a complete environment.
    pub fn launch_environment(&self) -> Option<Digest> {
        if self.cargo_environments.is_empty() {
            return None;
        }
        let mut bytes = b"fastgate.cargo.launch-environments.v1\0".to_vec();
        for (_, environment) in &self.cargo_environments {
            bytes.extend_from_slice(&environment.as_ref()?.0);
        }
        Some(Digest::of(&bytes))
    }

    pub fn append(&mut self, mut recorded: Self, offset: u64) -> Option<()> {
        recorded.map_orders(|order| order.checked_add(offset))?;
        self.execs.extend(recorded.execs);
        self.calls.extend(recorded.calls);
        self.cargo_environments.extend(recorded.cargo_environments);
        self.file_writes.extend(recorded.file_writes);
        Some(())
    }

    pub(crate) fn map_orders(&mut self, index: impl Fn(u64) -> Option<u64>) -> Option<()> {
        for exec in &mut self.execs {
            exec.epoch.order = index(exec.epoch.order)?;
        }
        for call in &mut self.calls {
            call.order = index(call.order)?;
            call.epoch.order = index(call.epoch.order)?;
            if let Some(linker) = &mut call.linker {
                linker.order = index(linker.order)?;
            }
        }
        for (exec, _) in &mut self.cargo_environments {
            exec.order = index(exec.order)?;
        }
        for write in &mut self.file_writes {
            write.start = index(write.start)?;
            write.order = index(write.order)?;
            if let Some(linker) = &mut write.linker {
                linker.order = index(linker.order)?;
            }
        }
        Some(())
    }

    pub(crate) fn retained_bytes(&self) -> Option<usize> {
        let calls = self
            .calls
            .capacity()
            .checked_mul(size_of::<CargoScriptCall>())?;
        let execs = self
            .execs
            .capacity()
            .checked_mul(size_of::<CargoScriptExec>())?;
        let environments = self
            .cargo_environments
            .capacity()
            .checked_mul(size_of::<(CargoScriptEpoch, Option<Digest>)>())?;
        let writes = self.file_writes.iter().try_fold(
            self.file_writes
                .capacity()
                .checked_mul(size_of::<CargoScriptFileWrite>())?,
            |sum, write| sum.checked_add(write.path.capacity()),
        )?;
        self.execs.iter().try_fold(
            calls
                .checked_add(execs)?
                .checked_add(environments)?
                .checked_add(writes)?,
            |sum, exec| {
                sum.checked_add(exec.path.capacity())?.checked_add(
                    exec.environment
                        .as_ref()
                        .and_then(|env| env.out_dir.as_ref())
                        .map_or(0, PathBuf::capacity),
                )
            },
        )
    }
}
