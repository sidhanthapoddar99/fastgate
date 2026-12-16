//! The Python environments that a command's programs run from. One in the checkout is an ignored
//! folder like any other; one elsewhere, or under a cache's name, counts only because a program of
//! the command lies in it.

use super::reach::Reach;
use super::self_selecting::base;
use crate::language::ToolQuery;
use fastgate_base::executable::{candidates, is_executable};
use fastgate_base::fs::regular;
use fastgate_base::hex;
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::Which;
use fastgate_cache::files::Files;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Tools that run a command in an environment of their own, and the words that make them say where
/// it is.
const KEEPERS: [(&str, &[&str]); 2] = [
    ("poetry", &["env", "info", "--path"]),
    ("pipenv", &["--venv"]),
];
/// The same for tools that nobody asks here.
const UNKNOWN: [&str; 5] = ["conda", "hatch", "mamba", "micromamba", "virtualenvwrapper"];

/// Where a command looks for its programs.
pub(super) struct Place<'a> {
    pub(super) files: &'a Files,
    pub(super) inventory: Option<&'a fastgate_cache::declared::Whole>,
    pub(super) cwd: &'a Path,
    pub(super) search: &'a OsStr,
    pub(super) env: &'a BTreeMap<String, String>,
    /// Asks a version manager which file it starts.
    pub(super) which: &'a Which<'a>,
}

/// What the programs of a command are, as far as Python runs them.
#[derive(Default)]
struct Found {
    environments: BTreeSet<PathBuf>,
    /// Where each Python that is in no environment lies.
    system: BTreeSet<PathBuf>,
}

/// The facts that the key holds for the packages of each Python that `required`, the programs a
/// command starts itself, or a word it reaches runs from.
pub(super) fn facts(
    place: &Place<'_>,
    (required, reach): (&[String], &Reach),
    ask: &dyn Fn(&ToolQuery) -> Result<String, String>,
    until: Instant,
) -> Result<Vec<(String, String)>, Unkeyable> {
    let mut found = Found {
        environments: kept(place.cwd, reach, ask)?,
        ..Found::default()
    };
    let homes = reach
        .words
        .iter()
        .map(Path::new)
        .filter(|path| path.is_absolute());
    let homes = homes.filter(|home| home.join("pyvenv.cfg").is_file());
    found.environments.extend(homes.map(Path::to_owned));
    let words = reach.words.iter().filter(|word| runs_python(word));
    for program in required.iter().chain(words) {
        place.trace(program, &mut found, 0)?;
    }
    place.activated(reach, &mut found);
    place.state_of(found, until)
}

/// The environments that the tools among the words say they keep.
fn kept(
    cwd: &Path,
    reach: &Reach,
    ask: &dyn Fn(&ToolQuery) -> Result<String, String>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut environments = BTreeSet::new();
    for word in &reach.words {
        let name = base(word);
        if UNKNOWN.contains(&name) {
            return Err(Unkeyable(format!(
                "`{name}` runs the command in an environment that fastgate cannot find. Name its \
                 Python instead, such as `.venv/bin/python`"
            )));
        }
        if let Some((keeper, args)) = KEEPERS.iter().find(|(keeper, _)| *keeper == name) {
            let query = ToolQuery {
                program: (*keeper).into(),
                args: args.iter().map(|&arg| arg.into()).collect(),
                cwd: cwd.to_owned(),
            };
            let said = ask(&query).map_err(Unkeyable)?;
            environments.insert(PathBuf::from(said.trim()));
        }
    }
    Ok(environments)
}

impl Place<'_> {
    /// What each Python in `found` has installed.
    fn state_of(&self, found: Found, until: Instant) -> Result<Vec<(String, String)>, Unkeyable> {
        let mut facts = Vec::new();
        for home in &found.environments {
            facts.push(self.packages(home, until)?);
        }
        if !found.system.is_empty() {
            let programs: Vec<_> = found.system.into_iter().collect();
            let user = self
                .env
                .get("HOME")
                .map(|home| Path::new(home).join(".local"));
            let state = self
                .files
                .system_python(&programs, user.as_deref(), until)?;
            facts.push(("packages of the system's Python".into(), hex::encode(state)));
        }
        Ok(facts)
    }

    /// What the environment in `home` has installed.
    pub(super) fn packages(
        &self,
        home: &Path,
        until: Instant,
    ) -> Result<(String, String), Unkeyable> {
        let name = format!("packages of {}", self.shown(home));
        if self
            .inventory
            .is_some_and(|whole| whole.records_installation(&home.join("pyvenv.cfg")))
        {
            return Ok((name, "checkout installation".into()));
        }
        let state = self.files.python_environment(home, until)?;
        Ok((name, hex::encode(state)))
    }

    /// Finds the Python that runs `program`: the one it is, the one whose environment holds it, or
    /// the one that the first line of its script names.
    fn trace(&self, program: &str, found: &mut Found, depth: u8) -> Result<(), Unkeyable> {
        let mut places = candidates(self.cwd, self.search, program);
        let Some(mut path) = places.find(|path| is_executable(path)) else {
            return Ok(());
        };
        let shim = path
            .parent()
            .is_some_and(|folder| folder.ends_with("shims"));
        if shim
            && let Some(manager) = fastgate_base::path::canonical(&path).ok()
            && let Ok(Some(chosen)) = (self.which)(&manager, program)
        {
            path = PathBuf::from(chosen.trim());
        }
        let real = fastgate_base::path::canonical(&path).unwrap_or_else(|_| path.clone());
        if let Some(home) = [&path, &real]
            .into_iter()
            .find_map(|path| environment(path))
        {
            found.environments.insert(home.to_owned());
            return Ok(());
        }
        if is_python(base(&path.to_string_lossy())) {
            found.system.extend([path, real]);
            return Ok(());
        }
        let first = regular::open(&real).ok().flatten();
        let first =
            first.and_then(|file| regular::read_from(std::io::Read::take(file, 256), 256).ok());
        let first = String::from_utf8_lossy(first.as_deref().unwrap_or_default()).into_owned();
        let line = first
            .strip_prefix("#!")
            .and_then(|line| line.lines().next());
        let mut words = line.unwrap_or_default().split_whitespace();
        let python = words.find(|word| is_python(base(word)));
        match python.filter(|_| depth < 2) {
            Some(python) => self.trace(python, found, depth + 1),
            None => Ok(()),
        }
    }

    /// Adds each environment on the search path that holds a program the words name, and the one
    /// that uv was told to use.
    fn activated(&self, reach: &Reach, found: &mut Found) {
        for folder in std::env::split_paths(self.search) {
            let folder = self.cwd.join(folder);
            if let Some(home) = environment(&folder.join("python"))
                && reach
                    .words
                    .iter()
                    .any(|word| !word.contains('/') && folder.join(word).is_file())
            {
                found.environments.insert(home.to_owned());
            }
        }
        let told = self
            .env
            .get("UV_PROJECT_ENVIRONMENT")
            .filter(|_| reach.words.contains("uv"));
        let told = told.map(|home| self.files.root().join(home));
        found.environments.extend(told.filter(|home| home.is_dir()));
    }

    /// The folder relative to the checkout, so two worktrees name their own alike.
    fn shown(&self, home: &Path) -> String {
        let home = home.strip_prefix(self.files.root()).unwrap_or(home);
        home.display().to_string()
    }
}

/// The environment in whose folder of programs `program` lies.
fn environment(program: &Path) -> Option<&Path> {
    let home = program.parent()?.parent()?;
    home.join("pyvenv.cfg").is_file().then_some(home)
}

fn is_python(name: &str) -> bool {
    let version = name
        .strip_prefix("python")
        .or_else(|| name.strip_prefix("pypy"));
    let version = version.map(|version| version.trim_end_matches(".exe"));
    version.is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// Whether a word names Python, a tool that runs tests with it, or a file in an environment.
fn runs_python(word: &str) -> bool {
    let name = base(word);
    let tool = matches!(
        name,
        "py.test" | "pytest" | "tox" | "nox" | "mypy" | "pyright" | "ruff"
    );
    tool || is_python(name) || word.contains("/bin/") || word.contains("/Scripts/")
}
