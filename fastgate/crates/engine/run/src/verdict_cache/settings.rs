//! The settings that a test tool takes from above its tests. A boundary holds the tests, and seldom
//! the files that say how they run, such as the `pyproject.toml` of the main folder. The key counts
//! these files, and the gate asks for a check by the same answer.

mod listed;
mod texts;

use super::behind::{FOLLOWERS, Look};
use crate::language::{Fact, Language, Languages, Outside, Setting};
use fastgate_base::parallel::ordered;
use fastgate_base::path::slashes;
use fastgate_base::threads::own_or_one;
use fastgate_workspace::boundary::{Scope, Tracking};
use fastgate_workspace::config::{Loaded, Run, RunKind};
pub(super) use listed::Seen;
use listed::{Listed, Searched};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use texts::Own;
pub(super) use texts::Texts;

/// The settings that a boundary leaves out: the files that count by their content, and the facts of
/// those that nobody opens.
pub(super) type LeftOut = (BTreeSet<PathBuf>, Vec<Fact>);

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

    /// Whether a tool takes its settings from here. A compiler says itself what it read.
    pub(super) fn has_tool(&self) -> bool {
        self.tool.is_some()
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

    /// What counts for a run beside the boundary.
    pub(super) fn left_out(&self, files: &dyn Listed) -> LeftOut {
        (self.counted(files, &BTreeSet::new()), self.unopened(files))
    }

    /// The settings that nobody opens, each with its size and time.
    fn unopened(&self, files: &dyn Listed) -> Vec<Fact> {
        let mut own = self.above(files, Setting::Unopened);
        own.retain(|path| !self.holds(Path::new(path)));
        let fact = |path: String| Fact::unopened(path.clone(), &files.root().join(path));
        own.into_iter().filter_map(fact).collect()
    }

    /// The whole path of each file outside the boundary whose content the key counts here: every
    /// setting that the tool reads, and the files that its settings name. Those of `gone` count
    /// where they stood.
    fn counted(&self, files: &dyn Listed, gone: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
        let Some(tool) = self.tool else {
            return BTreeSet::new();
        };
        let (language, cwd) = (self.language, &*self.cwd);
        let settings = &*self.above(files, Setting::Read);
        let places = files.places(&Own {
            language,
            tool,
            cwd,
            settings,
        });
        let top = files.root();
        let held = |path: &Path| path.strip_prefix(top).is_ok_and(|path| self.holds(path));
        let held = &held;
        let mut counted = language.led_to(&places, &Outside { held, gone });
        counted.extend(settings.iter().map(|path| top.join(path)));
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
    let files = Searched::of(look.checkout());
    let whole: BTreeSet<PathBuf> = changed.iter().map(|at| files.root().join(at)).collect();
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
            let counted = place.counted(&files, &whole);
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
    let files = Searched::of(look.checkout());
    let mut asked = HashSet::new();
    let places: Vec<_> = loaded
        .config
        .runs
        .iter()
        .filter_map(|(target, run)| {
            let new = asked.insert(alike(loaded, (target, run))?);
            new.then(|| Place::of(languages, (loaded, ""), target))?
        })
        .collect();
    for place in &places {
        paths.retain(|path| !place.takes(path));
        if paths.is_empty() {
            return paths;
        }
    }
    let with_tool: Vec<_> = places.iter().filter(|place| place.has_tool()).collect();
    let whole: Vec<PathBuf> = paths.iter().map(|path| files.root().join(path)).collect();
    let mut keep = vec![true; paths.len()];
    for place in with_tool {
        let counted = place.counted(&files, &BTreeSet::new());
        for (i, path) in whole.iter().enumerate() {
            if keep[i] && counted.contains(path) {
                keep[i] = false;
            }
        }
        if !keep.iter().any(|&k| k) {
            return Vec::new();
        }
    }
    paths
        .into_iter()
        .zip(keep)
        .filter_map(|(path, kept)| kept.then_some(path))
        .collect()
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
