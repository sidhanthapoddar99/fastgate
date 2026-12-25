//! What stands behind the commands of a recipe or a service: each script that one names, and each
//! that such a script sources or starts. The reader is the one that follows a check's own command,
//! so what counts for a check counts here as well.

mod look;

use super::named;
use super::reach::{Reach, ends_as_script};
use super::self_selecting::base;
use super::snapshot::until;
use super::words::Named;
use crate::resource_command::{environment, evidence_words};
use fastgate_cache::declared::{Hints, Listing, Place};
use fastgate_cache::files::Files;
use fastgate_cache::ordinary::Results;
use fastgate_diag::{Diagnostic, codes::select::COMPUTED_PROGRAM};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::keys::{resource::ResourceDef, service::ServiceDef};
use fastgate_workspace::config::{Loaded, Run, RunKind, Step};
use fastgate_workspace::git::Repo;
pub use look::Look;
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
    asks_git: bool,
    asks_branch: bool,
}

impl Behind {
    pub(super) fn of(reach: Reach, whole: impl Fn(&Path) -> PathBuf) -> Self {
        Self {
            asks_git: reach.git,
            asks_branch: reach.asks_branch(),
            scripts: reach.sources.iter().map(|path| whole(path)).collect(),
            programs: reach.programs,
            computed: reach.computed,
        }
    }

    /// `commands` in the checkout of `look`, each with the variables `env`. `said` when the project
    /// says in `reads` what they open. Then a name that nobody can follow adds nothing.
    pub(crate) fn look(
        look: &Look,
        commands: impl IntoIterator<Item = Command>,
        env: &BTreeMap<String, String>,
        said: bool,
    ) -> Self {
        Self::of(look.follow(commands, env), |path| look.whole(path)).limited(said)
    }

    pub(super) fn limited(mut self, said: bool) -> Self {
        if said {
            self.computed.clear();
            self.asks_git = self.programs.iter().any(|name| base(name) == "git");
        }
        self
    }

    /// Whether what Git says counts, and then whether the branch does too.
    pub(crate) fn git(&self) -> Option<bool> {
        let hidden = !self.computed.is_empty();
        (self.asks_git || hidden).then_some(self.asks_branch || hidden)
    }

    pub(super) fn join(&mut self, other: Self) {
        self.scripts.extend(other.scripts);
        self.programs.extend(other.programs);
        self.computed.extend(other.computed);
        self.asks_git |= other.asks_git;
        self.asks_branch |= other.asks_branch;
    }

    /// Says of each place that hides a name what it costs `who`, and the cure.
    pub(super) fn told(&self, who: &str) -> Vec<String> {
        let told = self.computed.iter().map(|site| {
            format!(
                "{who} runs `{site}`, which builds the name of a program or a script only when it \
                 runs, so every file of the checkout counts. Name the files that it opens in \
                 `reads`"
            )
        });
        told.collect()
    }
}

/// What a check's own command that hides a name costs it.
pub(super) fn hidden(site: &String) -> String {
    format!(
        "{site} computes a program name, so inputs across the checkout count. Write the program's \
         name as it is, or `reuse: false` if the program reads something outside the project."
    )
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

/// Each check that must run again because one of `changed`, whole paths, is a file that its words
/// name or that its commands lead to, with that path. The key counts the same files.
pub fn moved(loaded: &Loaded, look: &Look, changed: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let base = environment();
    let runs = loaded.config.runs.iter();
    let led = runs.filter_map(|(name, run)| {
        let words = Named::of(look.checkout.root(), loaded, (name, run));
        let mut named = changed.iter();
        let path = named.find(|path| words.holds(&look.below_top(path)));
        let path = path.or_else(|| led_to(loaded, look, (run, &base), changed));
        Some((name.clone(), path?.clone()))
    });
    led.collect()
}

/// The first of `changed` that is a script behind the commands of `run`, or data that one names.
fn led_to<'c>(
    loaded: &Loaded,
    look: &Look,
    (run, base): (&Run, &BTreeMap<String, String>),
    changed: &'c [PathBuf],
) -> Option<&'c PathBuf> {
    let steps = super::around::steps(&loaded.config, &[], run);
    let beside = beside(loaded, run, &steps);
    if !inspected(run, &beside) {
        return None;
    }
    let mut env = base.clone();
    env.extend(run.env.clone());
    let cwd = run.cwd.clone().unwrap_or_else(|| loaded.root.clone());
    let beside = beside.into_iter().map(|words| (loaded.root.clone(), words));
    let commands = beside.chain([(cwd, own_words(run))]);
    let mut reach = look.follow(commands.filter(|(_, words)| !words.is_empty()), &env);
    let data = std::mem::take(&mut reach.data_files);
    let data: BTreeSet<PathBuf> = data.iter().map(|path| look.whole(path)).collect();
    let words = std::mem::take(&mut reach.words);
    let behind = Behind::of(reach, |path| look.whole(path));
    let hidden = !behind.computed.is_empty();
    changed.iter().find(|path| {
        hidden
            || behind.scripts.contains(*path)
            || data.contains(*path)
            || gone(path) && named(&words, path)
    })
}

fn gone(path: &Path) -> bool {
    path.symlink_metadata().is_err()
}

/// Whether one of `words` can mean `path`, a file that is gone and that nobody can follow now.
fn named(words: &BTreeSet<String>, path: &Path) -> bool {
    let mut words = words.iter().map(|word| {
        let word = word.rsplit('=').next().unwrap_or(word);
        Path::new(word.trim_start_matches("../").trim_start_matches("./"))
    });
    words.any(|word| !word.as_os_str().is_empty() && path.ends_with(word))
}

/// The commands of a service or an older resource.
pub(super) fn of_resource(loaded: &Loaded, name: &str) -> Vec<Command> {
    let spec = &loaded.project.resource[name].value;
    if let Some(service) = &spec.service {
        return placed(&loaded.root, of_service(&loaded.root, spec, service));
    }
    let vars = spec.bindings();
    let words = spec
        .commands()
        .map(|command| evidence_words(command, &vars));
    words.map(|words| (loaded.root.clone(), words)).collect()
}

fn placed(root: &Path, lines: Vec<Vec<String>>) -> Vec<Command> {
    let lines = lines.into_iter();
    lines.map(|words| (root.to_owned(), words)).collect()
}

/// Each line of a service, also the one that ends it. A script that another word names, such as one
/// that a container gets, stands as a line of its own.
fn of_service(root: &Path, spec: &ResourceDef, service: &ServiceDef) -> Vec<Vec<String>> {
    let project = root.to_string_lossy();
    let ends = spec.release.iter().flat_map(|lines| &lines.value);
    let lines = spec.commands().chain(ends).map(|cmd| {
        let words = cmd.run.value.iter();
        words.map(|word| service.filled(&project, word)).collect()
    });
    let mut lines: Vec<Vec<String>> = lines.collect();
    let env = service.env.values();
    let env = env.map(|text| service.filled(&project, &text.value));
    let words = lines.iter().flatten().cloned().chain(env);
    let named: BTreeSet<_> = words
        .flat_map(|word| named::paths(root, root, &word))
        .filter(|path| ends_as_script(path))
        .collect();
    let named = named.into_iter();
    lines.extend(named.map(|path| vec![format!("./{}", path.display())]));
    lines
}

/// A look at the checkout of a project outside a run.
pub fn look(loaded: &Loaded) -> Result<Look, String> {
    Ok(Look::new(loaded, Box::new(checkout(loaded)?)))
}

/// The files of the checkout, outside a run.
pub(super) fn checkout(loaded: &Loaded) -> Result<Files, String> {
    let repo = Repo::open(&loaded.root).map_err(|why| why.cause)?;
    let exclude = loaded.project.fastignore.prefixed(Path::new(&repo.prefix));
    let files = Files::look(&repo, &index(loaded), &exclude, until());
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
/// name and the service has no `reads`, from the project's main folder.
pub(crate) fn service_files(loaded: &Loaded, name: &str) -> Result<Vec<PathBuf>, String> {
    // The files are those of the first look, and what stands in a script is read now.
    let look = Look::new(loaded, Box::new(super::looked::files(loaded)?));
    let said = loaded.project.resource[name].value.says_reads();
    let behind = Behind::look(&look, of_resource(loaded, name), &environment(), said);
    let paths: Vec<PathBuf> = match behind.computed.is_empty() {
        true => behind.scripts.into_iter().collect(),
        false => look.checkout.paths().map(|path| look.whole(path)).collect(),
    };
    let own = |path: PathBuf| Some(path.strip_prefix(&loaded.root).ok()?.to_owned());
    Ok(paths.into_iter().filter_map(own).collect())
}

/// The scripts behind the commands of `spec`, a part of a service, from the project's main folder.
pub(super) fn scripts(loaded: &Loaded, spec: &ResourceDef) -> Result<Vec<PathBuf>, String> {
    let root = &loaded.root;
    let service = spec.service.as_ref().ok_or("no service")?;
    let look = Look::new(loaded, Box::new(super::looked::files(loaded)?));
    let lines = placed(root, of_service(root, spec, service));
    let scripts = Behind::look(&look, lines, &environment(), true).scripts;
    let own = |path: PathBuf| Some(path.strip_prefix(root).ok()?.to_owned());
    Ok(scripts.into_iter().filter_map(own).collect())
}

/// A warning for each recipe and each service without `reads` whose scripts hide what they start.
pub fn check_scripts(loaded: &Loaded) -> Vec<Diagnostic> {
    let blocks = loaded.config.recipes.blocks.iter();
    let blocks: Vec<_> = blocks.filter(|(_, block)| !block.has_reads).collect();
    let services = loaded.project.resource.iter();
    let services: Vec<_> = services.filter(|(_, at)| !at.value.says_reads()).collect();
    if blocks.is_empty() && services.is_empty() {
        return Vec::new();
    }
    let Ok(look) = look(loaded) else {
        return Vec::new();
    };
    let env = environment();
    let mut told = Vec::new();
    for (name, block) in blocks {
        let folder = loaded.root.join(&block.root);
        let commands = block.run.iter();
        let commands = commands.map(|words| (folder.clone(), words.clone()));
        let behind = Behind::look(&look, commands, &env, false);
        told.extend(behind.told(&format!("the recipe `{name}`")));
    }
    for (name, _) in services {
        let behind = Behind::look(&look, of_resource(loaded, name), &env, false);
        told.extend(behind.told(&format!("the service `{}`", loaded.shown(name))));
    }
    let told = told.into_iter();
    told.map(|why| Diagnostic::warning(&COMPUTED_PROGRAM, why))
        .collect()
}
