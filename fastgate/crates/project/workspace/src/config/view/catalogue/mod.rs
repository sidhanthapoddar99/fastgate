//! Every setting fastgate reads, for a person who changes them one at a time: what each does,
//! what it may hold, the files that may hold it, and its value in each place that sets it. The
//! keys come from the schema of each kind of file, so a key that a new version adds is listed
//! without a change here. [`save`] changes one setting in the one file that holds it.

mod entries;
mod kind;
mod places;
mod save;
mod sources;
#[cfg(test)]
mod tests;

pub use save::{save, unset};
pub use sources::Source;

use super::files::Values;
use crate::config::form::files;
use crate::config::load::{self, FASTIGNORE, LoadOptions, Loaded, LoadedGlobal, PROJECT_FOLDER};
use crate::config::migrate::form::steps::leftovers;
use places::Places;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A place where a person keeps settings. Each has a file of its own for the settings of the whole
/// project, and others for one boundary, one language and so on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Layer {
    /// fastgate's home: every project on this machine.
    Global,
    /// The project's `.fastgate/`, committed: everyone who works on it.
    Project,
    /// `.fastgate/local/`, for this checkout alone.
    Local,
}

impl Layer {
    pub const ALL: [Layer; 3] = [Layer::Global, Layer::Project, Layer::Local];
}

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// Nobody set it; fastgate's own default.
    Default,
    /// A file of one of the three places.
    Layer(Layer),
    /// Another file, such as one in a machine folder that `config-dir` names.
    Other,
    /// A `FASTGATE_*` variable, named.
    Env(String),
    /// A command-line flag, named.
    Flag(String),
}

/// A value and where it is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    /// As JSON writes it on one line: `true`, `4`, `"2GiB"`, `["a", "b"]`.
    pub value: String,
    pub origin: Origin,
    /// `path:line` of a file; empty for a default, a variable or a flag.
    pub file: String,
}

/// What a setting may hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Flag,
    /// A whole number within these bounds, when the schema names them.
    Number {
        min: Option<i64>,
        max: Option<i64>,
    },
    /// Text, matching `pattern` when the schema names one; `example` is one value that matches.
    Text {
        pattern: Option<String>,
        example: Option<String>,
    },
    /// One of these values as a person writes them, each with what it means.
    OneOf(Vec<(String, String)>),
    /// A list of texts.
    List,
    /// A shape that a person edits in the file, such as a list of tables.
    Other,
}

/// One setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Dotted, as `config explain` takes it; a name with a dot in it is quoted.
    pub key: String,
    /// What it belongs to: a file with a name, such as `boundary api` or `language rust`, else the
    /// table it is in, such as `checks`. A key at the top is in `top level`.
    pub group: String,
    /// The key without what its group says: `unit.limit` in `boundary api`.
    pub name: String,
    pub about: String,
    pub kind: Kind,
    /// The value it has when no place sets it, as JSON writes it.
    pub default: Option<String>,
    /// The places that may hold it, each with the file that does.
    pub files: Vec<(Layer, PathBuf)>,
    /// Its value in each place that sets it, the one in force first.
    pub set: Vec<Held>,
    /// What a person should know about its value.
    pub note: Option<String>,
}

/// Every setting, for one project or for the machine alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalogue {
    /// The project's root; `None` outside a project, and then only global keys are listed.
    pub root: Option<PathBuf>,
    /// The file of each place for the settings of the whole project, whether or not it exists yet.
    pub files: Vec<(Layer, PathBuf)>,
    pub entries: Vec<Entry>,
    /// The other config files, each once; empty when the project does not load.
    pub sources: Vec<Source>,
    /// Why a file could not be read, in the loader's words. Its values are then missing.
    pub problems: Vec<String>,
}

/// A value to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Flag(bool),
    Number(i64),
    /// A word or text; it is written as the type the key's schema takes, so `true` for a key
    /// that takes `true`, `whole` or `false` is written as a boolean.
    Text(String),
    List(Vec<String>),
}

/// What to do to a setting in the file of one layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Set(Value),
    /// Take it out of the file, so the value below it, or the default, is in force again.
    Remove,
}

/// What a save did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub file: PathBuf,
    /// `false` when the file already said so and was left alone.
    pub changed: bool,
    /// What is in force for the key afterwards, which may come from a place above the file.
    pub in_force: Option<Held>,
}

/// Every setting for the project `options` find, or for the machine alone outside a project. A
/// project that does not load still lists the global settings, with the loader's words in
/// [`Catalogue::problems`].
pub fn read(options: &LoadOptions) -> Catalogue {
    let places = Places::new(options);
    let mut problems = Vec::new();
    let state = State::read(options, &places, &mut problems);
    let sources = match &state {
        State::Project(loaded) => sources::sources(loaded, &places),
        State::Machine(_) | State::Nothing => Vec::new(),
    };
    Catalogue {
        files: places.files(),
        entries: entries::entries(&state, &places),
        sources,
        problems,
        root: places.root,
    }
}

/// The text of one of this project's config files: one of [`Catalogue::files`], or one of its
/// [`Catalogue::sources`]. Any other path is refused, so the view reads no file it was not given.
/// One of the first that is not there yet reads as empty.
pub fn config_file(options: &LoadOptions, path: &Path) -> Result<String, String> {
    let own = Places::new(options).files();
    let own = own.iter().any(|(_, file)| file == path);
    if !own && !config_files(options).iter().any(|file| file == path) {
        return Err(format!(
            "{} is not one of this project's config files",
            path.display()
        ));
    }
    match load::read_regular(path) {
        Ok(text) => Ok(text),
        Err(e) if own && e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

/// Every config file there is for the project `options` finds, each once: the home's first, then
/// the project's own, whether they load or not, and the ones of an older fastgate that nobody
/// turned into the new form yet. With no project, the home's alone.
pub fn config_files(options: &LoadOptions) -> Vec<PathBuf> {
    let places = Places::new(options);
    let mut files = places.home_files();
    if let Some(root) = &places.root {
        let listed = files::list(&root.join(PROJECT_FOLDER)).unwrap_or_default();
        files.extend(places.files().into_iter().map(|(_, file)| file));
        files.extend(listed.files.into_iter().map(|file| file.path));
        files.push(root.join(FASTIGNORE));
        files.extend(leftovers(root).iter().map(|file| root.join(file)));
        if let Ok(loaded) = load::load(options) {
            files.extend(loaded.config_files().map(Path::to_owned));
        }
    }
    let mut seen = HashSet::new();
    files.retain(|file| file.is_file() && seen.insert(file.clone()));
    files
}

/// What was read for the settings.
enum State {
    Project(Box<Loaded>),
    /// The home alone, outside a project or beside one that does not load.
    Machine(Box<LoadedGlobal>),
    Nothing,
}

impl State {
    fn read(options: &LoadOptions, places: &Places, problems: &mut Vec<String>) -> Self {
        if places.root.is_some() {
            match load::load(options) {
                Ok(loaded) => return Self::Project(Box::new(loaded)),
                Err(faults) => problems.extend(said(&faults)),
            }
        }
        match options.home.as_deref().map(load::load_global) {
            Some(Ok(global)) => Self::Machine(Box::new(global)),
            Some(Err(faults)) => {
                problems.extend(said(&faults));
                Self::Nothing
            }
            None => Self::Nothing,
        }
    }

    fn values(&self) -> Values<'_> {
        match self {
            Self::Project(loaded) => Values::from(&**loaded),
            Self::Machine(global) => Values::from(&**global),
            Self::Nothing => Values::default(),
        }
    }
}

/// The errors among a load's diagnostics, in its own words.
fn said(faults: &[fastgate_diag::Diagnostic]) -> Vec<String> {
    let errors = faults
        .iter()
        .filter(|d| d.severity == fastgate_diag::Severity::Error);
    errors.map(|d| d.to_string()).collect()
}
