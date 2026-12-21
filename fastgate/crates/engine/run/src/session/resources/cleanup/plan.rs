//! Only the original command and its verified inputs can retire an instance.
use crate::resource_command::{command, program};
use fastgate_base::fs::{claimed::Claimed, dir::Dir, file::FileId, inspect, regular};
use fastgate_cache::declared;
use fastgate_workspace::{
    config::{Loaded, keys::resource::Bindings},
    select::Pattern,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const CHANGED: &str = "stop inputs or program changed. Restore the original files before cleanup";

#[derive(Serialize, Deserialize)]
pub(super) struct Plan {
    root: PathBuf,
    checkout: FileId,
    data: (u64, u64),
    globs: Vec<String>,
    names: Vec<PathBuf>,
    inputs: String,
    steps: Vec<Step>,
}

#[derive(Serialize, Deserialize)]
struct Step {
    tool: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    chain: BTreeMap<PathBuf, inspect::Identity>,
}

impl Step {
    fn chain(
        root: &Path,
        tool: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<PathBuf, inspect::Identity>, String> {
        let search = env.get("PATH").ok_or(CHANGED)?;
        let chain =
            declared::interpreter_chain(tool, Instant::now() + Duration::from_secs(10), |name| {
                declared::program(root, search.as_ref(), name, &|_, _| {
                    Err("use a pinned executable for cleanup".into())
                })
            })
            .map_err(
                |_| "cannot pin stop executable or interpreter. Use a fixed executable path",
            )?;
        chain
            .into_iter()
            .map(|path| {
                let real = fastgate_base::path::resolve_guarded(&path).ok_or(CHANGED)?;
                let file = regular::open(&real).map_err(|_| CHANGED)?.ok_or(CHANGED)?;
                let stamp = inspect::Identity::from_file(&file).map_err(|_| CHANGED)?;
                Ok((real, stamp))
            })
            .collect()
    }

    fn pin(root: &Path, tool: String, cmd: Command) -> Result<Self, String> {
        let args = cmd
            .get_args()
            .map(|arg| arg.to_str().map(str::to_owned).ok_or(CHANGED))
            .collect::<Result<_, _>>()?;
        let mut env = BTreeMap::new();
        for (name, value) in cmd.get_envs() {
            if let Some(value) = value {
                env.insert(
                    name.to_str().ok_or(CHANGED)?.to_owned(),
                    value.to_str().ok_or(CHANGED)?.to_owned(),
                );
            }
        }
        let chain = Self::chain(root, &tool, &env)?;
        Ok(Self {
            tool,
            args,
            env,
            chain,
        })
    }

    fn replay(&self, root: &Path) -> Result<Command, String> {
        if Self::chain(root, &self.tool, &self.env)? != self.chain {
            return Err(CHANGED.into());
        }
        let mut cmd = Command::new(&self.tool);
        for (k, _) in std::env::vars_os() {
            cmd.env_remove(k);
        }
        cmd.current_dir(root).args(&self.args).envs(&self.env);
        Ok(cmd)
    }
}

fn checkout(root: &Path) -> Result<FileId, String> {
    Dir::open_unlinked(root)
        .and_then(|d| d.id())
        .map_err(|_| "cannot verify resource checkout".into())
}

impl Plan {
    pub(super) fn pin(
        loaded: &Loaded,
        name: &str,
        dir: &Claimed,
        env: &BTreeMap<String, String>,
        vars: &Bindings<'_>,
    ) -> Result<Self, String> {
        let root = &loaded.root;
        let spec = &loaded.project.resource[name].value;
        let mut env = env.clone();
        env.insert("TMPDIR".into(), vars.dir.ok_or(CHANGED)?.to_owned());
        let mut steps = Vec::new();
        for cmd in &spec.stop {
            let tool = program(root, cmd, &env, vars)?;
            let child = command(root, cmd, &tool, &env, vars)?;
            steps.push(Step::pin(root, tool, child)?);
        }
        if steps.is_empty() {
            return Err("missing resource stop command".into());
        }
        let mut names = crate::verdict_cache::resource_names(root, spec);
        names.push(
            loaded
                .resource_path(name)
                .strip_prefix(root)
                .unwrap_or(loaded.resource_path(name))
                .to_owned(),
        );
        let mut plan = Self {
            root: root.clone(),
            checkout: checkout(root)?,
            data: dir.identity(),
            globs: spec.inputs.iter().map(|s| s.value.clone()).collect(),
            names,
            inputs: String::new(),
            steps,
        };
        plan.inputs = plan.digest()?;
        Ok(plan)
    }

    fn digest(&self) -> Result<String, String> {
        if checkout(&self.root)? != self.checkout {
            return Err(CHANGED.into());
        }
        let patterns: Vec<_> = self
            .globs
            .iter()
            .map(|glob| Pattern::in_file(glob.clone(), &self.root))
            .collect();
        let until = Instant::now() + Duration::from_secs(10);
        let mut names =
            declared::explicit_inputs(&self.root, &patterns, until).map_err(|_| CHANGED)?;
        names.extend(self.names.iter().cloned());
        fingerprint(&self.root, names, until)
    }

    pub(super) fn commands(&self, dir: &Claimed) -> impl Iterator<Item = Result<Command, String>> {
        self.steps.iter().map(move |step| {
            Claimed::reopen_claim(&dir.path().join("data"), self.data)?;
            // Even an earlier stop step may have replaced a later script.
            if self.digest()? != self.inputs {
                return Err(CHANGED.into());
            }
            step.replay(&self.root)
        })
    }
}

fn fingerprint(root: &Path, names: BTreeSet<PathBuf>, until: Instant) -> Result<String, String> {
    let mut hash = Sha256::new();
    for name in names {
        if Instant::now() >= until || fastgate_base::forbidden(&name) {
            return Err(CHANGED.into());
        }
        let Some(meta) = inspect::metadata(root, &name).map_err(|_| CHANGED)? else {
            continue;
        };
        if meta.is_dir() {
            continue;
        }
        let bytes = regular::read(&root.join(&name), 64 * 1024 * 1024)
            .map_err(|_| CHANGED)?
            .ok_or(CHANGED)?;
        let path = name.as_os_str().as_encoded_bytes();
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    Ok(fastgate_base::hex::encode(hash.finalize()))
}
