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
    private: Option<PathBuf>,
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
    chain: BTreeMap<PathBuf, Option<inspect::Identity>>,
}

impl Step {
    fn chain(
        root: &Path,
        tool: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<PathBuf, Option<inspect::Identity>>, String> {
        let search = env.get("PATH").ok_or(CHANGED)?;
        let mut first = true;
        let chain =
            declared::interpreter_chain(tool, Instant::now() + Duration::from_secs(10), |name| {
                if !first && Path::new(name).starts_with(root) {
                    return Err(fastgate_cache::Unkeyable::new(
                        "absolute checkout interpreter".into(),
                    ));
                }
                first = false;
                declared::program(root, search.as_ref(), name, &|_, _| {
                    Err("use a fixed cleanup tool".into())
                })
            })
            .map_err(
                |_| "cannot reproduce the stop program or interpreter from a private snapshot",
            )?;
        chain
            .into_iter()
            .map(|path| {
                let real = fastgate_base::path::resolve_guarded(&path).ok_or(CHANGED)?;
                if let Ok(relative) = path.strip_prefix(root) {
                    if real != path {
                        return Err(CHANGED.into());
                    }
                    return Ok((relative.to_owned(), None));
                }
                if real.starts_with(root) {
                    return Err(CHANGED.into());
                }
                let file = regular::open(&real).map_err(|_| CHANGED)?.ok_or(CHANGED)?;
                let stamp = inspect::Identity::from_file(&file).map_err(|_| CHANGED)?;
                Ok((real, Some(stamp)))
            })
            .collect()
    }

    fn programs(
        root: &Path,
        tool: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<PathBuf, Option<inspect::Identity>>, String> {
        let mut chain = Self::chain(root, tool, env)?;
        let mut words = vec![tool.to_owned()];
        words.extend_from_slice(args);
        let dir = env.get("FASTGATE_DIR").ok_or(CHANGED)?;
        let search = env.get("PATH").ok_or(CHANGED)?;
        for program in crate::verdict_cache::inner_tools(root, search.as_ref(), &words)? {
            let inner = Self::chain(root, &program, env)?;
            if inner.keys().any(|path| root.join(path).starts_with(dir)) {
                return Err("a stop program cannot come from private state".into());
            }
            chain.extend(inner);
        }
        Ok(chain)
    }

    fn check_operands(
        root: &Path,
        tool: &str,
        args: &[String],
        dir: &Path,
        names: &[PathBuf],
    ) -> Result<(), String> {
        let mut words = vec![tool.to_owned()];
        words.extend_from_slice(args);
        let portable = |word: &str, inline: bool| {
            let (_, value) = crate::resource_command::operand(word);
            let path = Path::new(value);
            !path
                .components()
                .any(|p| p == std::path::Component::ParentDir)
                && (!path.is_absolute()
                    || !inline && (path.starts_with(root) || path.starts_with(dir)))
        };
        if !args.iter().all(|arg| portable(arg, false)) {
            return Err("stop must use scripts and inputs inside the project".into());
        }
        let calls = crate::verdict_cache::resource_calls(&words);
        if let Some(body) = crate::verdict_cache::shell_source(&words)
            && (body.contains(root.to_str().ok_or(CHANGED)?)
                || !calls.iter().flatten().all(|arg| portable(arg, true)))
        {
            return Err("use relative project paths in stop shell commands".into());
        }
        for call in &calls {
            for script in crate::verdict_cache::resource_scripts(call)? {
                let rel = fastgate_base::path::project_path(root, script)
                    .ok_or("stop scripts must be verified project files")?;
                let file = Path::new(&rel);
                if !names.iter().any(|path| path == file)
                    || !matches!(inspect::regular(root, file), Ok(true))
                {
                    return Err("stop scripts must be verified project files".into());
                }
            }
        }
        Ok(())
    }

    fn pin(root: &Path, tool: String, cmd: Command, names: &[PathBuf]) -> Result<Self, String> {
        let args: Vec<String> = cmd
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
        let dir = env.get("FASTGATE_DIR").ok_or(CHANGED)?;
        Self::check_operands(root, &tool, &args, Path::new(dir), names)?;
        let chain = Self::programs(root, &tool, &args, &env)?;
        Ok(Self {
            tool,
            args,
            env,
            chain,
        })
    }

    fn replay(&self, root: &Path, snapshot: &Path) -> Result<Command, String> {
        let relocate = |path: &Path| match path.strip_prefix(root) {
            Ok(relative) => snapshot.join(relative),
            Err(_) => path.to_owned(),
        };
        let tool = relocate(Path::new(&self.tool));
        let mut env = self.env.clone();
        let search = env.get_mut("PATH").ok_or(CHANGED)?;
        let parts = std::env::split_paths(search).map(|p| relocate(&p));
        *search = std::env::join_paths(parts)
            .map_err(|_| CHANGED)?
            .into_string()
            .map_err(|_| CHANGED)?;
        let dir = self.env.get("FASTGATE_DIR").ok_or(CHANGED)?;
        let mut args = self.args.clone();
        for arg in &mut args {
            let (flag, value) = crate::resource_command::operand(arg);
            let path = Path::new(value);
            if !path.starts_with(dir)
                && let Ok(relative) = path.strip_prefix(root)
            {
                *arg = format!("{flag}{}", snapshot.join(relative).display());
            }
        }
        if Self::programs(snapshot, tool.to_str().ok_or(CHANGED)?, &args, &env)? != self.chain {
            return Err(CHANGED.into());
        }
        let mut cmd = Command::new(tool);
        for (k, _) in std::env::vars_os() {
            cmd.env_remove(k);
        }
        cmd.current_dir(snapshot).envs(env).args(args);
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
        home: &Path,
        name: &str,
        dir: &Claimed,
        env: &BTreeMap<String, String>,
        vars: &Bindings<'_>,
    ) -> Result<Self, String> {
        let root = &loaded.root;
        let spec = &loaded.project.resource[name].value;
        let mut env = env.clone();
        env.insert("TMPDIR".into(), vars.dir.ok_or(CHANGED)?.to_owned());
        let mut names = crate::verdict_cache::resource_names(root, spec, vars);
        let private = crate::resource_command::private_area(root, home);
        if let Some(area) = &private {
            names.retain(|name| !name.starts_with(area));
        }
        let mut steps = Vec::new();
        for cmd in &spec.stop {
            let tool = program(root, cmd, &env, vars)?;
            let child = command(root, cmd, &tool, &env, vars)?;
            steps.push(Step::pin(root, tool, child, &names)?);
        }
        if steps.is_empty() {
            return Err("missing resource stop command".into());
        }
        names.extend(
            steps
                .iter()
                .flat_map(|step| step.chain.keys().filter(|p| p.is_relative()).cloned()),
        );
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
            private,
            data: dir.identity(),
            globs: spec.inputs.iter().map(|s| s.value.clone()).collect(),
            names,
            inputs: String::new(),
            steps,
        };
        plan.inputs = plan.digest(root, None)?;
        Ok(plan)
    }

    fn digest(&self, root: &Path, copy: Option<&Path>) -> Result<String, String> {
        if checkout(&self.root)? != self.checkout {
            return Err(CHANGED.into());
        }
        let patterns: Vec<_> = self
            .globs
            .iter()
            .map(|glob| Pattern::in_file(glob.clone(), &self.root))
            .collect();
        let until = Instant::now() + Duration::from_secs(10);
        let mut names = declared::explicit_inputs(root, &patterns, until, self.private.as_deref())
            .map_err(|_| CHANGED)?;
        names.extend(self.names.iter().cloned());
        fingerprint(root, names, until, copy)
    }

    pub(super) fn commands(
        &self,
        dir: &Claimed,
        snapshot: &Claimed,
    ) -> impl Iterator<Item = Result<Command, String>> {
        self.steps.iter().enumerate().map(move |(index, step)| {
            Claimed::reopen_claim(&dir.path().join("data"), self.data)?;
            Claimed::reopen_claim(snapshot.path(), snapshot.identity())?;
            // Reconstruct exactly the checkout files being verified. After
            // this point a changed checkout cannot supply the actual script.
            let digest = if index == 0 {
                self.digest(&self.root, Some(snapshot.path()))?
            } else {
                self.digest(snapshot.path(), None)?
            };
            if digest != self.inputs {
                return Err(CHANGED.into());
            }
            step.replay(&self.root, snapshot.path())
        })
    }
}

fn fingerprint(
    root: &Path,
    names: BTreeSet<PathBuf>,
    until: Instant,
    copy: Option<&Path>,
) -> Result<String, String> {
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
        if let Some(dir) = copy {
            let dest = dir.join(&name);
            std::fs::create_dir_all(dest.parent().ok_or(CHANGED)?).map_err(|_| CHANGED)?;
            let mut file = std::fs::File::create_new(&dest).map_err(|_| CHANGED)?;
            use std::io::Write;
            file.write_all(&bytes)
                .and_then(|_| file.set_permissions(meta.permissions()))
                .map_err(|_| CHANGED)?;
        }
        hash.update(fastgate_base::fs::file::attributes(&meta).to_le_bytes());
        let path = name.as_os_str().as_encoded_bytes();
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    Ok(fastgate_base::hex::encode(hash.finalize()))
}
