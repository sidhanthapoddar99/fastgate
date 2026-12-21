//! Only the original command and its verified inputs can retire an instance.
use super::super::proof;
use crate::resource_command::{command, program};
use fastgate_base::fs::{claimed::Claimed, dir::Dir, file::FileId, inspect};
use fastgate_cache::declared;
use fastgate_workspace::{
    config::{Loaded, keys::resource::Bindings},
    select::Pattern,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retained: Option<(u64, u64)>,
}

#[derive(Serialize, Deserialize)]
struct Step {
    tool: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    chain: proof::Tools,
}

impl Step {
    fn programs(
        root: &Path,
        tool: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<proof::Tools, String> {
        let mut chain = proof::chain(root, tool, env)?;
        let mut words = vec![tool.to_owned()];
        words.extend_from_slice(args);
        let dir = env.get("FASTGATE_DIR").ok_or(CHANGED)?;
        let search = env.get("PATH").ok_or(CHANGED)?;
        for program in crate::verdict_cache::inner_tools(root, search.as_ref(), &words)? {
            let inner = proof::chain(root, &program, env)?;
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
        prepared: Option<&Path>,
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
                    || !inline
                        && (path.starts_with(root)
                            || path.starts_with(dir)
                            || prepared.is_some_and(|base| path.starts_with(base))))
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
        Self::check_operands(
            root,
            &tool,
            &args,
            Path::new(dir),
            env.get("FASTGATE_PREPARED").map(Path::new),
            names,
        )?;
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
                && !self
                    .env
                    .get("FASTGATE_PREPARED")
                    .is_some_and(|base| path.starts_with(base))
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
        retained: Option<&Claimed>,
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
        let (commands, copy_stops) = if retained.is_some() {
            (
                &spec.release.as_ref().ok_or("missing release")?.value,
                spec.stop.as_slice(),
            )
        } else {
            (&spec.stop, &[][..])
        };
        // The retained tree also supplies each copy's stop. A checkout
        // tool found through PATH may not be named by an input pattern.
        for cmd in commands.iter().chain(copy_stops) {
            let tool = program(root, cmd, &env, vars)?;
            let child = command(root, cmd, &tool, &env, vars)?;
            steps.push(Step::pin(root, tool, child, &names)?);
        }
        if steps.is_empty() && spec.release.is_none() {
            return Err("missing resource stop command".into());
        }
        names.extend(
            steps
                .iter()
                .flat_map(|step| step.chain.keys().filter(|p| p.is_relative()).cloned()),
        );
        // Only the copy's own receipt can run its bound stop commands.
        steps.truncate(commands.len());
        names.push(
            loaded
                .resource_path(name)
                .strip_prefix(root)
                .unwrap_or(loaded.resource_path(name))
                .to_owned(),
        );
        // An idle service can outlive the checkout edit that invalidated it.
        // Seal the original release inputs before it starts.
        let snapshot = retained
            .map(|parent| parent.claim_child("release"))
            .transpose()?;
        let mut plan = Self {
            root: root.clone(),
            checkout: checkout(root)?,
            private,
            data: dir.identity(),
            globs: spec
                .input_patterns(root)
                .into_iter()
                .map(|s| s.glob)
                .collect(),
            names,
            inputs: String::new(),
            steps,
            retained: snapshot.as_ref().map(Claimed::identity),
        };
        plan.inputs = plan.digest(root, snapshot.as_ref().map(Claimed::path))?;
        Ok(plan)
    }

    fn digest(&self, root: &Path, copy: Option<&Path>) -> Result<String, String> {
        let patterns: Vec<_> = self
            .globs
            .iter()
            .map(|glob| Pattern::in_file(glob.clone(), &self.root))
            .collect();
        let until = Instant::now() + Duration::from_secs(10);
        let mut names = declared::explicit_inputs(root, &patterns, until, self.private.as_deref())
            .map_err(|_| CHANGED)?;
        names.extend(self.names.iter().cloned());
        let durable = self.retained.is_some() && root == self.root;
        proof::fingerprint(root, names, until, copy.map(|path| (path, durable)))
    }

    /// A changed checkout or a damaged retained tree must fail while
    /// the copy is still a staging claim, before any external effect.
    pub(super) fn verify_generation(&self, generation: &Claimed) -> Result<(), String> {
        let source = Claimed::open_private(&generation.path().join("release"))?;
        if self.digest(source.path(), None)? != self.inputs {
            return Err(CHANGED.into());
        }
        for step in &self.steps {
            step.replay(&self.root, source.path())?;
        }
        Ok(())
    }

    pub(super) fn commands(
        &self,
        dir: &Claimed,
        snapshot: &Claimed,
        generation: Option<&Claimed>,
    ) -> impl Iterator<Item = Result<Command, String>> {
        self.steps.iter().enumerate().map(move |(index, step)| {
            if generation.is_none()
                && self.retained.is_none()
                && checkout(&self.root)? != self.checkout
            {
                return Err(CHANGED.into());
            }
            Claimed::reopen_claim(&dir.path().join("data"), self.data)?;
            Claimed::reopen_claim(snapshot.path(), snapshot.identity())?;
            // Reconstruct exactly the checkout files being verified. After
            // this point a changed checkout cannot supply the actual script.
            let digest = if index == 0 {
                // A warm copy keeps its generation pinned through stop.
                // Use the files retained for release, but verify them against
                // the copy's own digest and interpreter chain before launch.
                let source = match generation {
                    Some(parent) => Some(Claimed::open_private(&parent.path().join("release"))?),
                    None => self
                        .retained
                        .map(|id| Claimed::reopen_claim(&dir.path().join("release"), id))
                        .transpose()?,
                };
                self.digest(
                    source.as_ref().map_or(&self.root, Claimed::path),
                    Some(snapshot.path()),
                )?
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
