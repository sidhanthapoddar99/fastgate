//! The commands that end a service. Each is a plain line that runs as it is written, in the project's
//! folder, as `run` does. Nothing about how a line is written is refused: what fastgate can't
//! follow is only missing in the copy that it keeps of the files.
use super::{
    CHANGED, Plan, checkout,
    step::{Env, Step, no_manager},
};
use crate::{
    resource_command::{Lookup, environment, executable, inherited_search},
    session::resources::proof::{self, Look},
    verdict_cache::inner_tools,
};
use fastgate_base::fs::{claimed::Claimed, inspect};
use fastgate_cache::declared::{self, Which};
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_workspace::{
    config::{
        Loaded,
        keys::resource::{Bindings, ResourceCommand},
    },
    select::Pattern,
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// Where the commands of a plan run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::session::resources::cleanup) enum Place {
    /// In a copy of the files that the plan names, and only while those are what they were.
    Sealed,
    /// The lines of a service, in a copy of its files as they were when it started.
    Kept,
    /// The lines of a service, in the project's folder.
    Project,
}

/// The program that a line starts with its first word `name`, or why there is none. One that is
/// named by its path can still be built by the service's `run`.
fn program(root: &Path, search: &OsStr, name: &str) -> Result<PathBuf, String> {
    match executable(root, search, name) {
        Some(path) => Ok(path),
        None if name.contains('/') => Ok(root.join(name)),
        None => Err(format!("`{name}` is not on `PATH`")),
    }
}

/// The program `name` and all that it starts with `args`, as far as they can be told.
fn told(
    root: &Path,
    (name, args): (&str, &[String]),
    search: &OsStr,
    which: &Which<'_>,
) -> (Option<PathBuf>, Look) {
    let mut look = Look::default();
    let tool = look.add(root, name, search, which).ok();
    let words = [&[name.to_owned()], args].concat();
    for inner in inner_tools(root, search, &words).unwrap_or_default() {
        // A word that names no program, such as a function of the shell, says nothing here.
        let _ = look.add(root, &inner, search, which);
    }
    (tool, look)
}

impl Step {
    /// The line `step` of a service. `links` is as in [`Step::pin`].
    pub(super) fn line(
        root: &Path,
        step: &ResourceCommand,
        env: &Env,
        vars: &Bindings<'_>,
        links: &Path,
    ) -> Result<Self, String> {
        let name = &step.run.value[0];
        let (args, mut env) = Self::words(root, step, env, vars)?;
        let lookup = Lookup::new(step, &environment(), vars)?;
        let ask = proof::remembered(root, &lookup.env);
        let search = env.get("PATH").ok_or(CHANGED)?.clone();
        let (tool, look) = told(root, (name, &args), search.as_ref(), &lookup.which(&ask));
        let tool = match tool {
            Some(tool) => tool,
            None => program(root, search.as_ref(), name).map_err(|why| {
                let at = &step.run.source;
                format!("{why}, so nothing could end the service. It is written at {at}")
            })?,
        };
        let tool = tool.into_os_string().into_string();
        let tool = tool.map_err(|_| "resource command path is not UTF-8")?;
        // In the copy of the files a version manager would choose another version.
        if let Ok(Some(direct)) = look.direct(root, search.as_ref(), links) {
            let again = told(root, (&tool, &args), direct.as_ref(), &no_manager).1;
            if again.tools == look.tools {
                env.insert("PATH".into(), direct);
            }
        }
        Ok(Self {
            tool,
            args,
            env,
            chain: look.tools,
            installed: look.installed,
            typed: Some((name.clone(), search)),
        })
    }

    /// The line as `run` would start it now, with what the service's commands wrote.
    pub(super) fn in_project(&self, root: &Path, written: Env) -> Command {
        let mut env = self.env.clone();
        let mut tool = PathBuf::from(&self.tool);
        if let Some((name, search)) = &self.typed {
            env.insert("PATH".into(), search.clone());
            tool = executable(root, search.as_ref(), name).unwrap_or(tool);
        }
        env.extend(written);
        Self::command(&tool, &self.args, env, root)
    }

    /// The line in `folder`, a copy of the files that it needs.
    pub(super) fn in_copy(
        &self,
        root: &Path,
        folder: &Path,
        written: &Env,
    ) -> Result<Command, String> {
        let (mut tool, args, env) = self.moved(root, folder, written)?;
        // Prefer the version that started the service. Only a missing installed program
        // named by a bare word may be found again on the saved search path.
        if let Some((name, _)) = &self.typed
            && !name.contains('/')
            && !tool.starts_with(folder)
            && !tool.starts_with(root)
            && matches!(tool.try_exists(), Ok(false))
        {
            let search = env.get("PATH").ok_or(CHANGED)?;
            tool = program(folder, search.as_ref(), name)?;
        }
        Ok(Self::command(&tool, &args, env, folder))
    }
}

impl Plan {
    /// Where the commands run, one place after the other until they end well in one. A service's
    /// lines run in the project. Once a file of them has changed there, the kept ones go first,
    /// because they fit what was started. A line that needs more of the project than was kept fails
    /// with them, and may run again, as every `cleanup` must be able to.
    pub(in crate::session::resources::cleanup) fn places(
        &self,
        dir: &Claimed,
        generation: Option<&Claimed>,
    ) -> Vec<Place> {
        if self.written.is_none() {
            return vec![Place::Sealed];
        }
        let there = checkout(&self.root).is_ok();
        if there && self.is_as_it_was(&self.root) {
            return vec![Place::Project];
        }
        let kept = self.kept(dir, generation).ok().flatten();
        let kept = kept.filter(|kept| self.is_as_it_was(kept.path()));
        let kept = kept.map(|_| Place::Kept).into_iter();
        kept.chain(there.then_some(Place::Project)).collect()
    }

    fn is_as_it_was(&self, root: &Path) -> bool {
        self.digest(root, None).as_ref() == Ok(&self.inputs)
    }

    /// Copies the kept files into `snapshot`, so that no command changes them for the next try. The
    /// folder is called like the project's, because a program can name what it started after it.
    pub(super) fn unpacked(
        &self,
        dir: &Claimed,
        snapshot: &Claimed,
        generation: Option<&Claimed>,
    ) -> Result<PathBuf, String> {
        let kept = self.kept(dir, generation)?.ok_or(CHANGED)?;
        let folder = snapshot.path().join(self.root.file_name().ok_or(CHANGED)?);
        std::fs::create_dir(&folder).map_err(|_| CHANGED)?;
        if self.digest(kept.path(), Some(&folder))? != self.inputs {
            return Err(CHANGED.into());
        }
        Ok(folder)
    }
}

/// The files that `globs` name now, which leaves none of the globs. They count as they are when the
/// service starts, and one that comes later is no file of it.
pub(super) fn readable(
    root: &Path,
    globs: &mut Vec<Pattern>,
    private: Option<&Path>,
) -> BTreeSet<PathBuf> {
    let until = Instant::now() + Duration::from_secs(10);
    declared::explicit_inputs(root, &std::mem::take(globs), until, private).unwrap_or_default()
}

/// Whether a copy of `name` can stay with the service. A very large file and one that can hold
/// secrets can't.
pub(super) fn can_keep(root: &Path, name: &Path) -> bool {
    let fits = |len| usize::try_from(len).is_ok_and(|len| len <= proof::LARGEST);
    !fastgate_base::forbidden(name)
        && match inspect::metadata(root, name) {
            Ok(Some(file)) => file.is_dir() || file.is_file() && fits(file.len()),
            Ok(None) => true,
            Err(_) => false,
        }
}

/// The lines of the services whose program is not on this machine. No run can start such a service.
pub fn check_programs(loaded: &Loaded) -> Vec<Diagnostic> {
    let made = loaded.config.recipes.made_all();
    let (mut told, mut warnings) = (BTreeSet::new(), Vec::new());
    for resource in loaded.project.resource.values() {
        check_service(
            loaded,
            &resource.value,
            |p| made.holds(p),
            &mut told,
            &mut warnings,
        );
    }
    warnings
}

fn check_service(
    loaded: &Loaded,
    spec: &fastgate_workspace::config::keys::resource::ResourceDef,
    is_made: impl Fn(&str) -> bool,
    told: &mut BTreeSet<(String, String)>,
    warnings: &mut Vec<Diagnostic>,
) {
    let Some(service) = &spec.service else {
        return;
    };
    let root_text = loaded.root.to_string_lossy();
    let own = service
        .env
        .get("PATH")
        .map(|path| service.filled(&root_text, &path.value));
    let search = own.or_else(inherited_search).unwrap_or_default();
    let has_run = !spec.prepare.is_empty();
    let later = spec
        .release
        .iter()
        .flat_map(|c| &c.value)
        .chain(&spec.start.value)
        .chain(&spec.ready)
        .chain(&spec.stop)
        .map(|l| (l, has_run));
    let lines = spec
        .prepare
        .iter()
        .enumerate()
        .map(|(i, l)| (l, i > 0))
        .chain(later);
    for (line, may_be_built) in lines {
        let wrapped = (service.wrap_len > 0)
            .then(|| line.run.value.get(service.wrap_len))
            .flatten()
            .filter(|w| w.contains('/'));
        for raw in std::iter::once(&line.run.value[0]).chain(wrapped) {
            let name = service.filled(&root_text, raw);
            if let Err(why) =
                check_one(&loaded.root, search.as_ref(), &name, may_be_built, &is_made)
                && told.insert((service.name.clone(), name))
            {
                let why = format!("the service `{}` can't start here: {why}", service.name);
                let warning = Diagnostic::warning(&CANNOT_START, why);
                warnings.push(line.run.source.place(warning, &line.run.key));
            }
        }
    }
}

fn check_one(
    root: &Path,
    search: &OsStr,
    name: &str,
    may_be_built_by_run: bool,
    is_made: &impl Fn(&str) -> bool,
) -> Result<(), String> {
    if name.contains('{') || executable(root, search, name).is_some() {
        return Ok(());
    }
    if !name.contains('/') {
        return Err(format!("`{name}` is not on `PATH`"));
    }
    if let Some(rel) = relative_in_root(root, name)
        && (may_be_built_by_run || is_made(&rel))
    {
        return Ok(());
    }
    Err(format!("`{name}` was not found or is not executable"))
}

fn relative_in_root(root: &Path, name: &str) -> Option<String> {
    let path = Path::new(name);
    let rel = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(s) => parts.push(s.to_str()?),
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}
