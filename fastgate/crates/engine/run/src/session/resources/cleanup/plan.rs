//! Only the original command and its verified inputs can retire an instance.
mod written;
use super::super::proof;
use crate::resource_command::{Lookup, command, environment};
use fastgate_base::fs::{claimed::Claimed, dir::Dir, file::FileId, inspect};
use fastgate_cache::declared;
use fastgate_workspace::{
    config::{
        Loaded,
        keys::resource::{Bindings, ResourceCommand},
    },
    select::Pattern,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use written::Written;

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
    /// Where the variables stand that a service's commands wrote after this plan was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written: Option<Written>,
    /// How long the service lets one of its commands take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Step {
    tool: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    chain: proof::Tools,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    installed: BTreeSet<PathBuf>,
}

/// A stop runs in a copy of the project's files, where a version manager can choose another version
/// than in the project. So it starts the programs that were chosen when the resource started.
fn no_manager(_: &Path, _: &str) -> Result<Option<String>, String> {
    Err("a stop does not ask it".into())
}

impl Step {
    /// The path of the program `name`, and all that it starts with `args`.
    fn programs(
        root: &Path,
        (name, args): (&str, &[String]),
        env: &BTreeMap<String, String>,
        which: &declared::Which<'_>,
        untold: &dyn Fn(&str, &str) -> String,
    ) -> Result<(String, proof::Look), String> {
        let search = env.get("PATH").ok_or(CHANGED)?.as_ref();
        let dir = env.get("FASTGATE_DIR").ok_or(CHANGED)?;
        let mut look = proof::Look::default();
        let mut add = |name: &str| {
            look.add(root, name, search, which)
                .map_err(|why| untold(name, &why))
        };
        let tool = add(name)?.into_os_string().into_string();
        let tool = tool.map_err(|_| "resource command path is not UTF-8")?;
        let mut words = vec![tool.clone()];
        words.extend_from_slice(args);
        for program in crate::verdict_cache::inner_tools(root, search, &words)? {
            add(&program)?;
        }
        if look.tools.keys().any(|p| root.join(p).starts_with(dir)) {
            return Err("a stop program cannot come from private state".into());
        }
        Ok((tool, look))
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

    /// `links` is a folder to make for links to programs, beside the resource's own data.
    fn pin(
        root: &Path,
        step: &ResourceCommand,
        env: &BTreeMap<String, String>,
        vars: &Bindings<'_>,
        (names, links): (&[PathBuf], &Path),
    ) -> Result<Self, String> {
        let name = &step.run.value[0];
        let cmd = command(root, step, name, env, vars)?;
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
        // `env` has this copy's folder too. Without it the question is the same for every copy.
        let lookup = Lookup::new(step, &environment(), vars)?;
        let ask = proof::remembered(root, &lookup.env);
        let which = lookup.which(&ask);
        let untold = |name: &str, why: &str| proof::untold(step, name, why);
        let (tool, look) = Self::programs(root, (name, &args), &env, &which, &untold)?;
        let dir = env.get("FASTGATE_DIR").ok_or(CHANGED)?;
        Self::check_operands(
            root,
            &tool,
            &args,
            Path::new(dir),
            env.get("FASTGATE_PREPARED").map(Path::new),
            names,
        )?;
        let search = env.get_mut("PATH").ok_or(CHANGED)?;
        if let Some(direct) = look.direct(root, (*search).as_ref(), links)? {
            *search = direct;
            let (_, again) = Self::programs(root, (&tool, &args), &env, &no_manager, &untold)?;
            if again.tools != look.tools {
                let why = "two versions of a program are in the folders that its command needs";
                return Err(untold(name, why));
            }
        }
        Ok(Self {
            tool,
            args,
            env,
            chain: look.tools,
            installed: look.installed,
        })
    }

    fn replay(
        &self,
        root: &Path,
        snapshot: &Path,
        written: &BTreeMap<String, String>,
    ) -> Result<Command, String> {
        let relocate = |path: &Path| match path.strip_prefix(root) {
            Ok(relative) => snapshot.join(relative),
            Err(_) => path.to_owned(),
        };
        let mut tool = PathBuf::from(&self.tool);
        if tool
            .strip_prefix(root)
            .is_ok_and(|relative| self.chain.contains_key(relative))
        {
            tool = relocate(&tool);
        }
        let mut env = self.env.clone();
        env.extend(written.clone());
        let search = env.get_mut("PATH").ok_or(CHANGED)?;
        let parts = std::env::split_paths(search).flat_map(|part| {
            let place = root.join(&part);
            let installed = self.installed.contains(&place).then_some(place);
            std::iter::once(relocate(&part)).chain(installed)
        });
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
        let name = tool.to_str().ok_or(CHANGED)?;
        let gone = |name: &str, why: &str| format!("{CHANGED}. `{name}`: {why}");
        let (_, look) = Self::programs(snapshot, (name, &args), &env, &no_manager, &gone)?;
        // An installed program can have been updated or linked since, and it stays the same program
        // for this command. Else nobody could end the service any more.
        if !look.tools.keys().eq(self.chain.keys()) {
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
    /// Whether these are the commands of a service that end its fresh copies.
    pub(super) fn is_for_copies(&self) -> bool {
        matches!(self.written, Some(Written::Copies))
    }

    /// The end of a command that starts now, when all of them have to be done at `until`.
    pub(super) fn ends(&self, until: Instant) -> Instant {
        let limit = self.limit_ms.map(Duration::from_millis);
        let own = limit.and_then(|limit| Instant::now().checked_add(limit));
        own.map_or(until, |own| own.min(until))
    }

    pub(super) fn pin(
        loaded: &Loaded,
        home: &Path,
        name: &str,
        dir: &Claimed,
        env: &BTreeMap<String, String>,
        vars: &Bindings<'_>,
        (parent, kept): (&Claimed, bool),
    ) -> Result<Self, String> {
        let root = &loaded.root;
        let spec = &loaded.project.resource[name].value;
        let mut env = env.clone();
        env.insert("TMPDIR".into(), vars.dir.ok_or(CHANGED)?.to_owned());
        let mut names = crate::verdict_cache::resource_names(root, spec, vars);
        names.extend(crate::verdict_cache::ending_files(loaded, name)?);
        let private = crate::resource_command::private_area(root, home);
        if let Some(area) = &private {
            names.retain(|name| !name.starts_with(area));
        }
        let mut steps = Vec::new();
        let (commands, copy_stops) = if kept {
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
            let links = parent.path().join(format!("programs-{}", steps.len()));
            steps.push(Step::pin(root, cmd, &env, vars, (&names, &links))?);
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
        // The file of a service says more than what its commands need.
        if spec.service.is_none() {
            let file = loaded.resource_path(name);
            names.push(file.strip_prefix(root).unwrap_or(file).to_owned());
        }
        // An idle service can outlive the checkout edit that invalidated it.
        // Seal the original release inputs before it starts.
        let snapshot = kept.then(|| parent.claim_child("release")).transpose()?;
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
            written: Written::of(spec, kept),
            limit_ms: spec.service.as_ref().and_then(|service| service.limit_ms),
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
            step.replay(&self.root, source.path(), &BTreeMap::new())?;
        }
        Ok(())
    }

    pub(super) fn commands(
        &self,
        dir: &Claimed,
        snapshot: &Claimed,
        generation: Option<&Claimed>,
    ) -> Result<impl Iterator<Item = Result<Command, String>>, String> {
        let written = match self.written {
            Some(written) => written.read(&dir.path().join("data"))?,
            None => vec![BTreeMap::new()],
        };
        let all = written
            .into_iter()
            .flat_map(|env| self.steps.iter().map(move |step| (step, env.clone())));
        Ok(all.enumerate().map(move |(index, (step, env))| {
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
            step.replay(&self.root, snapshot.path(), &env)
        }))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    /// Why a stop that starts `words` is refused. `ROOT` stands for the checkout, `DATA` for the
    /// private data of the instance and `AWAY` for a folder elsewhere.
    fn refused(words: &[&str]) -> Option<String> {
        let folder = tempfile::tempdir().unwrap();
        let top = fastgate_base::path::canonical(folder.path()).unwrap();
        let [root, data, away] = ["checkout", "data", "away"].map(|name| top.join(name));
        for place in [&root, &data, &away] {
            fs::create_dir(place).unwrap();
            for file in ["stop.sh", "stop.py", "stop=blue.sh", "other.sh", "bound"] {
                let of_checkout = format!("#!{}\n", root.join("other.sh").display());
                let first = match file {
                    "bound" => of_checkout.as_str(),
                    _ => "#!/bin/sh\n",
                };
                let file = place.join(file);
                fs::write(&file, first).unwrap();
                fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let words = words.iter().map(|word| {
            let word = word.replace("ROOT", &text(&root));
            word.replace("DATA", &text(&data))
                .replace("AWAY", &text(&away))
        });
        let words: Vec<_> = words.collect();
        let env = BTreeMap::from([
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("FASTGATE_DIR".to_owned(), text(&data)),
        ]);
        let untold = |name: &str, why: &str| format!("{name}: {why}");
        let (name, args) = words.split_first().unwrap();
        let names = ["stop.sh", "stop.py"].map(PathBuf::from);
        Step::programs(&root, (name, args), &env, &no_manager, &untold)
            .and_then(|(tool, _)| Step::check_operands(&root, &tool, args, &data, None, &names))
            .err()
    }

    /// A stop runs in a copy of the project's verified files. So whatever else could change between
    /// the start and the stop may not give it a program, a script, a folder or a search path.
    #[test]
    fn a_stop_starts_only_installed_programs_and_verified_files_of_the_project() {
        let private = "cannot come from private state";
        let outside = "inside the project";
        let verified = "must be verified project files";
        let relative = "use relative project paths";
        let fixed = "keep the project directory and tool search path fixed";
        let mut wrong = Vec::new();
        for (words, why) in [
            (&["sh", "stop.sh"][..], None),
            (&["./stop.sh"], None),
            (&["sh", "-c", "exec sh stop.sh"], None),
            (&["sh", "stop.sh", "--state=DATA", "DATA/handle"], None),
            (&["env", "python3", "-W", "error", "stop.py", "DATA"], None),
            (&["env", "python3", "-X", "dev", "stop.py", "DATA"], None),
            (&["env", "DATA/stop.sh"], Some(private)),
            (&["env", "unresolved-cleanup-tool"], Some("no program")),
            (&["sh", "other.sh"], Some(verified)),
            (&["sh", "DATA/stop.sh"], Some(verified)),
            (&["python3", "-W", "error", "DATA/stop.py"], Some(verified)),
            (&["python3", "-X", "dev", "DATA/stop.py"], Some(verified)),
            (&["python3", "-B", "DATA/stop.py"], Some(verified)),
            (&["python3", "-O", "DATA/stop.py"], Some(verified)),
            (
                &["sh", "-c", "exec sh \"$FASTGATE_DIR/stop.sh\""],
                Some(fixed),
            ),
            (&["sh", "-c", "exec \"$FASTGATE_DIR/stop.sh\""], Some(fixed)),
            (&["sh", "AWAY/stop.sh"], Some(outside)),
            (&["sh", "AWAY/stop=blue.sh"], Some(outside)),
            (&["sh", "-c", "exec sh AWAY/stop.sh"], Some(relative)),
            (&["sh", "-c", "exec sh ROOT/stop.sh"], Some(relative)),
            (&["./bound"], Some("as its interpreter")),
            (&["sh", "-c", "cd private && exec sh stop.sh"], Some(fixed)),
            (
                &["sh", "-c", "PATH=\"$FASTGATE_DIR:$PATH\" exec sh stop.sh"],
                Some(fixed),
            ),
            (
                &["sh", "-c", "exec sh -c 'cd private && sh stop.sh'"],
                Some(fixed),
            ),
        ] {
            let told = refused(words);
            let right = match (&told, why) {
                (Some(told), Some(why)) => told.contains(why),
                (told, why) => told.is_none() && why.is_none(),
            };
            if !right {
                wrong.push(format!("{words:?}: {told:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("; "));
    }
}
