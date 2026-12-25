//! The settings that a test tool takes from above its tests. A boundary holds the tests, and seldom
//! the files that say how they run, such as the `pyproject.toml` of the main folder. The key counts
//! these files, and the gate asks for a check by the same answer.

use super::behind::{FOLLOWERS, Look};
use super::reach::Checkout;
use crate::language::{Fact, Language, Languages, Setting, Settings};
use fastgate_base::parallel::ordered;
use fastgate_base::path::slashes;
use fastgate_base::sync::lock;
use fastgate_base::threads::own_or_one;
use fastgate_cache::files::Files;
use fastgate_workspace::boundary::{Scope, Tracking};
use fastgate_workspace::config::{Loaded, Run, RunKind};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The files of a checkout, for somebody who looks for a few of them by their names.
pub(super) trait Listed: Sync {
    fn root(&self) -> &Path;

    /// The path of every file with a name that `takes` accepts, from the checkout's top. Every
    /// target of one `tool` asks the same, so the list is searched once for all of them.
    fn named(&self, tool: &'static str, takes: &dyn Fn(&str) -> bool) -> Arc<[String]>;
}

impl Listed for Files {
    fn root(&self) -> &Path {
        self.root()
    }

    fn named(&self, tool: &'static str, takes: &dyn Fn(&str) -> bool) -> Arc<[String]> {
        self.named(tool, takes)
    }
}

/// A look outside a run, with what each tool found in it.
struct Searched<'a> {
    checkout: &'a dyn Checkout,
    found: Mutex<BTreeMap<&'static str, Arc<[String]>>>,
}

impl Listed for Searched<'_> {
    fn root(&self) -> &Path {
        self.checkout.root()
    }

    fn named(&self, tool: &'static str, takes: &dyn Fn(&str) -> bool) -> Arc<[String]> {
        let name = |path: &Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(takes)
        };
        let search = || {
            let own = self.checkout.paths().filter(|path| name(path));
            own.filter_map(slashes).collect()
        };
        Arc::clone(lock(&self.found).entry(tool).or_insert_with(search))
    }
}

/// Where the tool of one target looks for its settings. Every path is from the checkout's top.
pub(super) struct Place<'a> {
    language: &'a dyn Language,
    /// The name of the tool. A compiler has none, because it says itself what it read.
    tool: Option<&'static str>,
    /// The folder of the project.
    project: PathBuf,
    /// The folder where the tool starts.
    cwd: PathBuf,
    /// The target's boundary, with those that it uses.
    scope: Scope,
}

impl<'a> Place<'a> {
    /// `None` for a target that no language runs, and for one without a boundary, whose key counts
    /// every file.
    pub(super) fn of(
        languages: &Languages<'a>,
        (loaded, project): (&Loaded, &str),
        target: &str,
    ) -> Option<Self> {
        let run = loaded.config.runs.get(target)?;
        let project = PathBuf::from(project);
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        Some(Self {
            language: languages.of(run)?,
            tool: run.kind.suite().map(|suite| suite.tool.name()),
            cwd: project.join(cwd.strip_prefix(&loaded.root).unwrap_or(cwd)),
            project,
            scope: Scope::new(&loaded.project, target).ok()?,
        })
    }

    /// Whether an edit of the file at `path`, which the boundary leaves out, asks for the target.
    pub(super) fn takes(&self, path: &str) -> bool {
        self.setting(path).is_some() && !self.holds(Path::new(path))
    }

    /// How the tool uses the file at `path`, when it has the name of a setting and stands where the
    /// tool looks for one.
    fn setting(&self, path: &str) -> Option<Setting> {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let setting = self.language.setting(name)?;
        self.is_above(Path::new(folder)).then_some(setting)
    }

    /// Whether `folder` holds the one where the tool starts, or can hold a file of the boundary.
    fn is_above(&self, folder: &Path) -> bool {
        let reaches = |own: &Path| slashes(own).is_none_or(|own| self.scope.reaches(&own));
        self.cwd.starts_with(folder) || folder.strip_prefix(&self.project).is_ok_and(reaches)
    }

    /// Whether the boundary holds the file at `path`, so that it counts already.
    fn holds(&self, path: &Path) -> bool {
        let own = path.strip_prefix(&self.project).ok().and_then(slashes);
        own.is_some_and(|own| self.scope.matches(&own, Tracking::Tracked))
    }

    /// Each setting where the tool looks for one that the key counts as `kind`, from the checkout's
    /// top. A compiler has none, because it says itself what it read.
    fn above(&self, files: &dyn Listed, kind: Setting) -> Vec<String> {
        let Some(tool) = self.tool else {
            return Vec::new();
        };
        let counts = |name: &str| {
            let setting = self.language.setting(name);
            setting.is_some_and(|setting| setting != Setting::Found)
        };
        let named = files.named(tool, &counts);
        let own = named.iter().filter(|path| self.setting(path) == Some(kind));
        own.cloned().collect()
    }

    /// The settings that nobody opens, each with its size and time.
    pub(super) fn unopened(&self, files: &dyn Listed) -> Vec<Fact> {
        let mut own = self.above(files, Setting::Unopened);
        own.retain(|path| !self.holds(Path::new(path)));
        let fact = |path: String| Fact::unopened(path.clone(), &files.root().join(path));
        own.into_iter().filter_map(fact).collect()
    }

    /// The whole path of each file outside the boundary whose content the key counts here: every
    /// setting that the tool reads, and the files that its settings name. `there` says which files
    /// exist.
    pub(super) fn counted(
        &self,
        files: &dyn Listed,
        there: &dyn Fn(&Path) -> bool,
    ) -> BTreeSet<PathBuf> {
        let top = files.root();
        let own = self.above(files, Setting::Read);
        let settings: BTreeSet<_> = own.iter().map(|path| top.join(path)).collect();
        let held = |path: &Path| path.strip_prefix(top).is_ok_and(|path| self.holds(path));
        let mut counted = self.language.led_to(&Settings {
            files: &settings,
            cwd: &top.join(&self.cwd),
            held: &held,
            there,
        });
        counted.extend(settings);
        // Fastgate opens no file that may hold credentials.
        counted.retain(|path| !held(path) && !fastgate_base::forbidden(path));
        counted
    }
}

/// Each target that must run again because one of `changed` is a setting of its tool, with that
/// path. The paths are from the checkout's top, as `project` is, the project's folder. A file that is
/// gone counts where it stood.
pub fn moved(
    languages: &Languages<'_>,
    (loaded, project, look): (&Loaded, &str, &Look),
    changed: &[String],
) -> BTreeMap<String, String> {
    let files = Searched {
        checkout: look.checkout(),
        found: Mutex::default(),
    };
    let whole: BTreeSet<PathBuf> = changed.iter().map(|at| files.root().join(at)).collect();
    let there = |path: &Path| whole.contains(path) || path.is_file();
    let runs = loaded.config.runs.iter();
    let groups: HashMap<_, _> = runs
        .clone()
        .filter_map(|run| Some((alike(loaded, run)?, run.0)))
        .collect();
    let groups: Vec<_> = groups.into_iter().collect();
    let asked = |(_, target): &(_, &String)| {
        let place = Place::of(languages, (loaded, project), target)?;
        let by_name = changed.iter().find(|path| place.takes(path)).cloned();
        let led = || {
            let counted = place.counted(&files, &there);
            let path = counted.iter().find(|path| whole.contains(*path))?;
            slashes(path.strip_prefix(files.root()).ok()?)
        };
        by_name.or_else(led)
    };
    let answers = ordered(&groups, own_or_one().min(FOLLOWERS), asked);
    // Nobody knows about a group without an answer, so its targets run.
    let answers = answers
        .into_iter()
        .map(|path| path.unwrap_or_else(|| changed.first().cloned()));
    let known: HashMap<_, _> = groups.iter().map(|(group, _)| group).zip(answers).collect();
    let moved = runs.filter_map(|run| {
        let path = known.get(&alike(loaded, run)?)?.clone()?;
        Some((run.0.clone(), path))
    });
    moved.collect()
}

/// What targets that take the same settings share: the boundary, the folder, and the tool. The
/// kind tells those without a tool of their own apart.
type Alike<'l> = (
    &'l str,
    Option<&'l PathBuf>,
    Option<&'static str>,
    std::mem::Discriminant<RunKind>,
);

/// `None` for a target without a boundary, whose key counts every file.
fn alike<'l>(loaded: &'l Loaded, (target, run): (&'l String, &'l Run)) -> Option<Alike<'l>> {
    let boundary = &loaded.project.target.get(target)?.value.boundary;
    let boundary = boundary.as_ref()?.value.as_str();
    let tool = run.kind.suite().map(|suite| suite.tool.name());
    let kind = std::mem::discriminant(&run.kind);
    Some((boundary, run.cwd.as_ref(), tool, kind))
}

/// `paths` without those that a test tool of the project takes its settings from, and without those
/// that such settings name. All paths are from the project's folder.
pub fn no_settings<'p>(
    languages: &Languages<'_>,
    (loaded, look): (&Loaded, &Look),
    mut paths: Vec<&'p str>,
) -> Vec<&'p str> {
    let files = Searched {
        checkout: look.checkout(),
        found: Mutex::default(),
    };
    let mut asked = HashSet::new();
    let places = loaded.config.runs.iter().filter_map(|(target, run)| {
        let new = asked.insert(alike(loaded, (target, run))?);
        new.then(|| Place::of(languages, (loaded, ""), target))?
    });
    for place in places {
        paths.retain(|path| !place.takes(path));
        if paths.is_empty() {
            break;
        }
        let counted = place.counted(&files, &Path::is_file);
        paths.retain(|path| !counted.contains(&files.root().join(path)));
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};

    /// Cargo and Go name no tool, and a `custom` has none. It takes no settings, so its answer must
    /// not stand for the tests beside it.
    #[test]
    fn targets_of_one_boundary_share_the_answer_only_when_they_are_of_one_kind() {
        let dir = tempfile::tempdir().expect("a folder");
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
            std::fs::write(path, text).expect("a file");
        };
        write("fastgate.toml", "");
        write(
            ".fastgate/boundaries/api.toml",
            "paths = ['api/**']\n\
             [target.one]\nrunner = 'command'\ncommand = ['true']\n\
             [target.two]\nrunner = 'command'\ncommand = ['true']\n\
             [target.unit]\nrunner = 'rust'\npackages = ['api']\n",
        );
        let main = dir.path().join("fastgate.toml");
        let loaded = load(&LoadOptions::files_only(Find::File(main)));
        let loaded = loaded.unwrap_or_else(|faults| panic!("{faults:#?}"));
        let runs = &loaded.config.runs;
        let of = |name: &str| alike(&loaded, runs.get_key_value(name).expect(name)).expect(name);
        assert_eq!(of("one"), of("two"));
        assert_ne!(of("one"), of("unit"));
    }
}
