//! One command that ends a resource, with the programs that it starts.
use super::CHANGED;
use crate::{
    resource_command::{Lookup, command, environment},
    session::resources::proof,
};
use fastgate_base::fs::inspect;
use fastgate_cache::declared;
use fastgate_workspace::config::keys::resource::{Bindings, ResourceCommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) type Env = BTreeMap<String, String>;

#[derive(Serialize, Deserialize)]
pub(super) struct Step {
    pub(super) tool: String,
    pub(super) args: Vec<String>,
    pub(super) env: Env,
    pub(super) chain: proof::Tools,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) installed: BTreeSet<PathBuf>,
    /// The first word of a service's line and the search path that it has in the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) typed: Option<(String, String)>,
}

/// A stop runs in a copy of the project's files, where a version manager can choose another version
/// than in the project. So it starts the programs that were chosen when the resource started.
pub(super) fn no_manager(_: &Path, _: &str) -> Result<Option<String>, String> {
    Err("a stop does not ask it".into())
}

impl Step {
    /// The path of the program `name`, and all that it starts with `args`.
    fn programs(
        root: &Path,
        (name, args): (&str, &[String]),
        env: &Env,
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

    /// The words after the program, and every variable that the command has.
    pub(super) fn words(
        root: &Path,
        step: &ResourceCommand,
        env: &Env,
        vars: &Bindings<'_>,
    ) -> Result<(Vec<String>, Env), String> {
        let text = |word: &OsStr| word.to_str().map(str::to_owned).ok_or(CHANGED);
        let cmd = command(root, step, &step.run.value[0], env, vars)?;
        let args = cmd.get_args().map(text).collect::<Result<_, _>>()?;
        let env = cmd.get_envs().filter_map(|(name, value)| {
            let pair = |value| Ok((text(name)?, text(value)?));
            value.map(pair)
        });
        Ok((args, env.collect::<Result<_, &str>>()?))
    }

    /// `links` is a folder to make for links to programs, beside the resource's own data.
    pub(super) fn pin(
        root: &Path,
        step: &ResourceCommand,
        env: &Env,
        vars: &Bindings<'_>,
        (names, links): (&[PathBuf], &Path),
    ) -> Result<Self, String> {
        let name = &step.run.value[0];
        let (args, mut env) = Self::words(root, step, env, vars)?;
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
            typed: None,
        })
    }

    /// The program, its words and its variables in `snapshot`, a copy of files of `root`.
    pub(super) fn moved(
        &self,
        root: &Path,
        snapshot: &Path,
        written: &Env,
    ) -> Result<(PathBuf, Vec<String>, Env), String> {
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
        Ok((tool, args, env))
    }

    pub(super) fn command(tool: &Path, args: &[String], env: Env, folder: &Path) -> Command {
        let mut cmd = Command::new(tool);
        for (k, _) in std::env::vars_os() {
            cmd.env_remove(k);
        }
        cmd.current_dir(folder).envs(env).args(args);
        cmd
    }

    pub(super) fn replay(
        &self,
        root: &Path,
        snapshot: &Path,
        written: &Env,
    ) -> Result<Command, String> {
        let (tool, args, env) = self.moved(root, snapshot, written)?;
        let name = tool.to_str().ok_or(CHANGED)?;
        let gone = |name: &str, why: &str| format!("{CHANGED}. `{name}`: {why}");
        let (_, look) = Self::programs(snapshot, (name, &args), &env, &no_manager, &gone)?;
        // An installed program can have been updated or linked since, and it stays the same program
        // for this command. Else nobody could end the service any more.
        if !look.tools.keys().eq(self.chain.keys()) {
            return Err(CHANGED.into());
        }
        Ok(Self::command(&tool, &args, env, snapshot))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
