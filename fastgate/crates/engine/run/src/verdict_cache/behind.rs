//! What stands behind the commands of a recipe or a service: each script that one names, and each
//! that such a script sources or starts. The reader is the one that follows a check's own command,
//! so what counts for a check counts here as well.

mod forgotten;
mod hidden;
mod look;

use super::named;
use super::reach::{Reach, ends_as_script};
use super::snapshot::until;
use super::words::Named;
use crate::resource_command::environment;
use fastgate_base::parallel::ordered;
use fastgate_base::threads::own_or_one;
use fastgate_cache::files::Files;
use fastgate_cache::ordinary::Results;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::keys::{resource::ResourceDef, service::ServiceDef};
use fastgate_workspace::config::{Loaded, Run, RunKind};
use fastgate_workspace::git::Repo;
pub(super) use forgotten::forgotten;
pub use forgotten::{check_recipes, check_recipes_in};
pub(crate) use hidden::counts_every_file;
pub use hidden::{check_scripts, check_scripts_in, hidden_by, trusted_reads, trusted_reads_in};
pub use look::Look;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// How many threads follow the commands of a project's checks at most.
pub(super) const FOLLOWERS: usize = 8;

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
    /// Container engines invoked by the commands or their scripts.
    pub(crate) engines: BTreeSet<&'static str>,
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
            engines: reach.engines,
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
        let reach = look.follow(commands, env).limited(said);
        Self::of(reach, |path| look.whole(path))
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
        self.engines.extend(other.engines);
        self.asks_git |= other.asks_git;
        self.asks_branch |= other.asks_branch;
    }

    /// Says of each place that hides a name what it costs `who`, and the cure.
    pub(super) fn told(&self, who: &str) -> Vec<String> {
        self.computed.iter().map(|site| unread(who, site)).collect()
    }
}

/// What the place `site` that hides a name costs `who`, a recipe or a service without `reads`.
fn unread(who: &str, site: &str) -> String {
    format!(
        "{who} runs `{site}`, which builds the name of a program or a script only when it runs, so \
         every file of the checkout counts. Name the files that it opens in `reads`"
    )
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

/// Whether a check starts anything whose scripts must be followed. Its compiler knows the rest.
pub(super) fn inspected(run: &Run) -> bool {
    let compiles = matches!(run.kind, RunKind::Rust(_) | RunKind::Go(_));
    !compiles || !run.wrap.is_empty()
}

/// Each check that must run again because one of `changed`, whole paths, is a file that its words
/// name or that its commands lead to, with that path. The key counts the same files.
pub fn moved(loaded: &Loaded, look: &Look, changed: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let base = environment();
    let runs: Vec<_> = loaded.config.runs.iter().collect();
    // A check that says what it reads is followed to its end, which can take many scripts.
    let led = ordered(&runs, own_or_one().min(FOLLOWERS), |(name, run)| {
        let words = Named::of(look.checkout.root(), loaded, (name, run));
        let mut named = changed.iter();
        let path = named.find(|path| words.holds(&look.below_top(path)));
        let path = path.or_else(|| led_to(loaded, look, (name, run, &base), changed));
        Some(((*name).clone(), path?.clone()))
    });
    let answers = runs.iter().zip(led);
    // One that nobody could follow to its end runs.
    let some = |(name, _): &(&String, &Run)| Some(((*name).clone(), changed.first()?.clone()));
    let led = answers.filter_map(|(run, led)| led.unwrap_or_else(|| some(run)));
    led.collect()
}

/// Whether the project says in `reads` what the command of the check `name` opens. Only a `custom`
/// can: the `reads` of other checks add to what their tool is known to open.
pub(super) fn says_reads(loaded: &Loaded, name: &str) -> bool {
    let target = loaded.project.target.get(name);
    target.is_some_and(|target| target.value.says_reads == Some(true))
}

/// The command of `run` with the variables that it starts with, or `None` for a check that starts
/// nothing whose scripts are followed.
fn command(
    loaded: &Loaded,
    run: &Run,
    base: &BTreeMap<String, String>,
) -> Option<(Command, BTreeMap<String, String>)> {
    let words = own_words(run);
    if !inspected(run) || words.is_empty() {
        return None;
    }
    let mut env = base.clone();
    env.extend(run.env.clone());
    let cwd = run.cwd.clone().unwrap_or_else(|| loaded.root.clone());
    Some(((cwd, words), env))
}

/// The command of `run` as a list, for callers that follow lists of commands.
pub(super) fn commands(
    loaded: &Loaded,
    run: &Run,
    base: &BTreeMap<String, String>,
) -> Option<(Vec<Command>, BTreeMap<String, String>)> {
    let (cmd, env) = command(loaded, run, base)?;
    Some((vec![cmd], env))
}

/// The first of `changed` that is a script behind the commands of `run`, or data that one names.
fn led_to<'c>(
    loaded: &Loaded,
    look: &Look,
    (name, run, base): (&str, &Run, &BTreeMap<String, String>),
    changed: &'c [PathBuf],
) -> Option<&'c PathBuf> {
    let (command, env) = command(loaded, run, base)?;
    let mut reach = match says_reads(loaded, name) {
        true => look.follow([command], &env).limited(true),
        false => look.follow_to_doubt([command], &env),
    };
    let data = std::mem::take(&mut reach.data_files);
    let data: BTreeSet<PathBuf> = data.iter().map(|path| look.whole(path)).collect();
    let words = std::mem::take(&mut reach.words);
    let hidden = reach.git_selection || !reach.computed.is_empty();
    let behind = Behind::of(reach, |path| look.whole(path));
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

/// The commands of a service.
pub(super) fn of_resource(loaded: &Loaded, name: &str) -> Vec<Command> {
    let spec = &loaded.project.resource[name].value;
    let service = spec.service.as_ref();
    let lines = service.map(|service| of_service(&loaded.root, spec, service));
    placed(&loaded.root, lines.unwrap_or_default())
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
    let repo = Repo::open_kept(&loaded.root).map_err(|why| why.cause)?;
    if let Some(names) = repo.listing().ok().and_then(|listed| listed.names())
        && !names.iter().any(|name| name == ".gitmodules")
    {
        return Ok(Look::new(
            loaded,
            Box::new(super::reach::Names::new(
                super::words::canonical(&repo.top),
                names,
            )),
        ));
    }
    let exclude = loaded.project.fastignore.prefixed(Path::new(&repo.prefix));
    let files =
        Files::look(&repo, &index(loaded, &repo), &exclude, until()).map_err(|why| why.0)?;
    Ok(Look::new(loaded, Box::new(files)))
}

/// A lightweight look outside a run that lists the checkout from Git and reads only the scripts
/// that commands lead to, without hashing every file of the repository.
pub fn look_names(loaded: &Loaded) -> Result<Look, String> {
    let repo = Repo::open_kept(&loaded.root).map_err(|why| why.cause)?;
    match repo.first_checkout_candidates() {
        Ok(Some(names)) => Ok(Look::of_checkout_names(loaded, repo.top.clone(), names)),
        _ => look(loaded),
    }
}

/// Whether an admission that waited must select again. An unreadable
/// checkout needs a fresh selection too.
pub fn checkout_moved(loaded: &Loaded, since: std::time::SystemTime) -> bool {
    let Ok(files) = checkout(loaded) else {
        return true;
    };
    !files.written_since(since).is_empty() || files.names_moved_since(since)
}

/// The files of the checkout, outside a run.
pub(crate) fn checkout(loaded: &Loaded) -> Result<Files, String> {
    let repo = Repo::open_kept(&loaded.root).map_err(|why| why.cause)?;
    let exclude = loaded.project.fastignore.prefixed(Path::new(&repo.prefix));
    let files = Files::look(&repo, &index(loaded, &repo), &exclude, until());
    files.map_err(|why| why.0)
}

/// `names` with each service that one of them depends on.
pub fn with_depended(loaded: &Loaded, names: &[String]) -> BTreeSet<String> {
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
fn index(loaded: &Loaded, repo: &Repo) -> PathBuf {
    let folder = || {
        let home = Home::existing(&fastgate_store::locate().ok()?).ok()??;
        let project = match loaded.config.project_id.as_deref() {
            Some(id) => ProjectId::explicit(id).ok()?,
            None => ProjectId::from_git_common_dir(&repo.common_dir().ok()?),
        };
        let store = Results::open_verdict(&home, &project).ok()?;
        Some(store.folder().to_owned())
    };
    folder().unwrap_or_else(|| loaded.file.join("none"))
}

/// The scripts behind the commands of a service, or every file of the checkout where one hides a
/// name and the service has no `reads`, from the project's main folder.
pub(crate) fn service_files(loaded: &Loaded, name: &str) -> Result<(Vec<PathBuf>, bool), String> {
    // The files are those of the first look, and what stands in a script is read now.
    let look = Look::new(loaded, Box::new(super::looked::files(loaded)?));
    let said = loaded.project.resource[name].value.says_reads();
    let behind = Behind::look(&look, of_resource(loaded, name), &environment(), said);
    let paths: Vec<PathBuf> = match behind.computed.is_empty() {
        true => behind.scripts.into_iter().collect(),
        false => look.checkout.paths().map(|path| look.whole(path)).collect(),
    };
    let own = |path: PathBuf| Some(path.strip_prefix(&loaded.root).ok()?.to_owned());
    Ok((
        paths.into_iter().filter_map(own).collect(),
        !behind.engines.is_empty(),
    ))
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
