//! What stands behind the commands of a recipe or a service: each script that one names, and each
//! that such a script sources or starts. The reader is the one that follows a check's own command,
//! so what counts for a check counts here as well.

use super::reach::{Reach, Sources, followed};
use super::snapshot::until;
use crate::resource_command::{environment, evidence_words};
use fastgate_cache::declared::{Hints, Listing, Place};
use fastgate_cache::files::Files;
use fastgate_cache::ordinary::Results;
use fastgate_diag::{Diagnostic, codes::select::COMPUTED_PROGRAM};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{Loaded, Run, RunKind, Step};
use fastgate_workspace::git::Repo;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One command, with the folder it starts in.
pub(crate) type Command = (PathBuf, Vec<String>);

#[derive(Debug, Default)]
pub(crate) struct Behind {
    /// Whole paths.
    pub(crate) scripts: BTreeSet<PathBuf>,
    /// The programs that the commands and these scripts start, as they call them.
    pub(crate) programs: BTreeSet<String>,
    /// Each place where a name is built only when it runs, so that nobody can follow it.
    pub(crate) computed: BTreeSet<String>,
    /// Whether one of them asks Git, and whether it asks for the branch.
    pub(crate) git: Option<bool>,
}

impl Behind {
    pub(super) fn of(reach: Reach, root: &Path) -> Self {
        let branch = reach.asks_branch() || !reach.computed.is_empty();
        Self {
            git: (reach.git || !reach.computed.is_empty()).then_some(branch),
            scripts: reach.sources.iter().map(|path| root.join(path)).collect(),
            programs: reach.programs,
            computed: reach.computed,
        }
    }

    /// `commands` in the checkout as `files` found it, each with the variables `env`.
    pub(crate) fn look(
        (loaded, files): (&Loaded, &Files),
        commands: impl IntoIterator<Item = Command>,
        env: &BTreeMap<String, String>,
    ) -> Self {
        let sources = Sources::new(&loaded.root, &loaded.project.cache);
        let commands = commands
            .into_iter()
            .map(|(folder, words)| (folder, words, env));
        Self::of(followed(&sources, files, commands), files.root())
    }

    /// Warns of each place that hides a name, for `who`.
    fn warnings(self, who: &str) -> impl Iterator<Item = Diagnostic> {
        self.computed.into_iter().map(move |site| {
            let why = format!(
                "{who} runs `{site}`, which builds the name of a program or a script only when it \
                 runs, so every file of the checkout counts for it"
            );
            Diagnostic::warning(&COMPUTED_PROGRAM, why)
        })
    }
}

/// The words that a check starts with itself.
pub(super) fn own_words(run: &Run) -> Vec<String> {
    let mut words = run.wrap.clone();
    // A Rust target's own words are a filter, which names tests and no program.
    if !matches!(run.kind, RunKind::Rust(_)) {
        words.extend(run.kind.arguments().cloned());
    }
    words
}

/// The commands that run beside a check: those of its `steps`, and what its database starts.
pub(super) fn beside(loaded: &Loaded, run: &Run, steps: &[(&str, &Step)]) -> Vec<Vec<String>> {
    let words = |(_, step): &(_, &Step)| step.wrap.iter().chain(&step.argv).cloned().collect();
    let mut beside: Vec<Vec<String>> = steps.iter().map(words).collect();
    beside.extend(super::snapshot::hooks(loaded, run));
    beside
}

/// Whether a check starts anything whose scripts must be followed. Its compiler knows the rest.
pub(super) fn inspected(run: &Run, beside: &[Vec<String>]) -> bool {
    let compiles = matches!(run.kind, RunKind::Rust(_) | RunKind::Go(_));
    !compiles || !beside.is_empty() || !run.wrap.is_empty()
}

/// Each check that must run again because one of `changed`, whole paths, is a file that its
/// commands lead to, with that path. The key counts the same files.
pub fn moved(loaded: &Loaded, files: &Files, changed: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let sources = Sources::new(&loaded.root, &loaded.project.cache);
    let runs = loaded.config.runs.iter();
    let led = runs.filter_map(|(name, run)| {
        let steps = super::around::steps(&loaded.config, &[], run);
        let beside = beside(loaded, run, &steps);
        if !inspected(run, &beside) {
            return None;
        }
        let env = environment();
        let env = env.into_iter().chain(run.env.clone()).collect();
        let cwd = run.cwd.clone().unwrap_or_else(|| loaded.root.clone());
        let beside = beside.into_iter().map(|words| (loaded.root.clone(), words));
        let commands = beside.chain([(cwd, own_words(run))]);
        let commands = commands.filter(|(_, words)| !words.is_empty());
        let commands = commands.map(|(folder, words)| (folder, words, &env));
        let reach = followed(&sources, files, commands);
        let data = reach.data_files.clone();
        let behind = Behind::of(reach, files.root());
        let hidden = !behind.computed.is_empty();
        let counts =
            |path: &&PathBuf| hidden || behind.scripts.contains(*path) || data.contains(*path);
        Some((name.clone(), changed.iter().find(counts)?.clone()))
    });
    led.collect()
}

/// The commands of a service or an older resource.
pub(super) fn of_resource(loaded: &Loaded, name: &str) -> Vec<Command> {
    let spec = &loaded.project.resource[name].value;
    let vars = spec.bindings();
    let words = spec
        .commands()
        .map(|command| evidence_words(command, &vars));
    words.map(|words| (loaded.root.clone(), words)).collect()
}

/// A look at the checkout of a project outside a run, with no home or before one is there.
pub fn look(loaded: &Loaded) -> Result<Files, String> {
    checkout(loaded, &index(loaded))
}

/// The same with the folder that holds its index.
pub(crate) fn checkout(loaded: &Loaded, folder: &Path) -> Result<Files, String> {
    let repo = Repo::open(&loaded.root).map_err(|why| why.cause)?;
    let exclude = loaded.project.fastignore.prefixed(Path::new(&repo.prefix));
    let files = Files::look(&repo, folder, &exclude, until());
    files.map_err(|why| why.0)
}

/// What Git says of the checkout beside its files, for a script that asks it.
pub(crate) fn git_state(loaded: &Loaded, index: &Path, branch: bool) -> Result<String, String> {
    let repo = Repo::open(&loaded.root).map_err(|why| why.cause)?;
    let place = Place {
        compiled: &loaded.compiled,
        exclude: loaded.project.fastignore.prefixed(Path::new(&repo.prefix)),
        repo,
        folder: index.to_owned(),
        hints: Hints::new(),
    };
    let listing = Listing::look(Arc::new(place), until(), false);
    let state = listing.and_then(|listing| listing.git_state(branch));
    state.map(fastgate_base::hex::encode).map_err(|why| why.0)
}

/// `names` with each service that one of them depends on.
pub(super) fn with_depended(loaded: &Loaded, names: &[String]) -> BTreeSet<String> {
    let (mut found, mut next) = (BTreeSet::new(), names.to_vec());
    while let Some(name) = next.pop() {
        let resource = loaded.project.resource.get(&name);
        if let Some(service) = resource.and_then(|resource| resource.value.service.as_ref())
            && !found.contains(&name)
        {
            next.extend(service.depends_on.iter().map(|other| other.value.clone()));
        }
        found.insert(name);
    }
    found
}

/// Where the project's home keeps what earlier looks read of a checkout. Without a home it is below
/// a file, where nobody can write, and then each look reads the files again.
fn index(loaded: &Loaded) -> PathBuf {
    let folder = || {
        let home = Home::existing(&fastgate_store::locate().ok()?).ok()??;
        let project = match loaded.config.project_id.as_deref() {
            Some(id) => ProjectId::explicit(id).ok()?,
            None => {
                let repo = Repo::open(&loaded.root).ok()?;
                ProjectId::from_git_common_dir(&repo.common_dir().ok()?)
            }
        };
        let store = Results::open_verdict(&home, &project).ok()?;
        Some(store.folder().to_owned())
    };
    folder().unwrap_or_else(|| loaded.file.join("none"))
}

/// The scripts behind the commands of a service, or every file of the checkout where one hides a
/// name, from the project's main folder.
pub(crate) fn service_files(loaded: &Loaded, name: &str) -> Result<Vec<PathBuf>, String> {
    let files = look(loaded)?;
    let behind = Behind::look((loaded, &files), of_resource(loaded, name), &environment());
    let paths: Vec<PathBuf> = match behind.computed.is_empty() {
        true => behind.scripts.into_iter().collect(),
        false => files.paths().map(|path| files.root().join(path)).collect(),
    };
    let own = |path: PathBuf| Some(path.strip_prefix(&loaded.root).ok()?.to_owned());
    Ok(paths.into_iter().filter_map(own).collect())
}

/// A warning for each recipe and each service whose scripts hide what they start.
pub fn check_scripts(loaded: &Loaded) -> Vec<Diagnostic> {
    let recipes = &loaded.config.recipes.blocks;
    if recipes.is_empty() && loaded.project.resource.is_empty() {
        return Vec::new();
    }
    let Ok(files) = look(loaded) else {
        return Vec::new();
    };
    let env = environment();
    let look = |commands| Behind::look((loaded, &files), commands, &env);
    let mut told = Vec::new();
    for (name, block) in recipes {
        let folder = loaded.root.join(&block.root);
        let commands = block
            .run
            .iter()
            .map(|words| (folder.clone(), words.clone()));
        told.extend(look(commands.collect()).warnings(&format!("the recipe `{name}`")));
    }
    for name in loaded.project.resource.keys() {
        let commands = of_resource(loaded, name);
        told.extend(look(commands).warnings(&format!("the resource `{name}`")));
    }
    told
}
