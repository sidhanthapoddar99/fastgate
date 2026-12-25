//! Every setting fastgate reads, for a person who changes them one at a time: what each does,
//! what it may hold, the files that may hold it, and its value in each place that sets it. The
//! keys come from the committed JSON Schemas at runtime, so a key a new version adds is listed
//! without a change here. [`save`] changes one setting in the one file that holds it.

mod held;
mod kind;
mod old_file;
mod save;
mod sources;
#[cfg(test)]
mod tests;
pub(in crate::config) mod walk;

pub use save::{save, unset};
pub use sources::Source;

use crate::config::keys::global::GLOBAL_FILE;
use crate::config::load::folder::Part;
use crate::config::load::{self, LOCAL_FILE, LoadOptions, PROJECT_FILE};
use std::path::{Path, PathBuf};

/// A place a person keeps settings in, each with its own file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Layer {
    /// `fastgate.toml` in fastgate's home: every project on this machine.
    Global,
    /// The project's `fastgate.toml`, its boundaries' files and its ignore list.
    Project,
    /// `fastgate.local.toml` beside it, for this checkout alone.
    Local,
}

impl Layer {
    pub const ALL: [Layer; 3] = [Layer::Global, Layer::Project, Layer::Local];

    fn kind(self) -> load::LayerKind {
        match self {
            Self::Global => load::LayerKind::Global,
            Self::Project => load::LayerKind::Project,
            Self::Local => load::LayerKind::Local,
        }
    }
}

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// Nobody set it; fastgate's own default.
    Default,
    /// One of the three files a person edits.
    Layer(Layer),
    /// Another file the project reads with its own: an include, a file under `.fastgate/`,
    /// `fastgate.extra.json`, or a machine folder that `config-dir` names.
    Other,
    /// A `FASTGATE_*` variable, named.
    Env(String),
    /// A command-line flag, named.
    Flag(String),
}

/// A value and where it is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    /// As TOML writes it: `true`, `4`, `"2GiB"`, `["a", "b"]`.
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
    /// A list of strings.
    List,
    /// A shape a person edits in the file, such as a list of `[[rule]]` tables.
    Other,
}

/// One setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Dotted, as `config explain` takes it; a name with a dot in it is quoted.
    pub key: String,
    /// The table it is in, its names apart: `test`, `target web`. A key at the top is in
    /// `top level`.
    pub group: String,
    pub about: String,
    pub kind: Kind,
    /// fastgate's default as TOML writes it, when the schema names one.
    pub default: Option<String>,
    /// The layers whose own file may hold it.
    pub layers: Vec<Layer>,
    /// Its value in each place that sets it, the one in force first.
    pub set: Vec<Held>,
    /// What a person should know before changing it.
    pub note: Option<String>,
}

/// Every setting, for one project or for the machine alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalogue {
    /// The project's root; `None` outside a project, and then only global keys are listed.
    pub root: Option<PathBuf>,
    /// Each layer's own file, whether or not it exists yet.
    pub files: Vec<(Layer, PathBuf)>,
    pub entries: Vec<Entry>,
    /// The project's other config files, each once; empty outside a project or when it does not
    /// load.
    pub sources: Vec<Source>,
    /// Why a layer could not be read, in the loader's words. Its values are then missing.
    pub problems: Vec<String>,
}

/// A value to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Flag(bool),
    Number(i64),
    /// A word or text; it is written as the type the key's schema takes, so `true` for a key
    /// that takes `true`, `"whole"` or `false` is written as a boolean.
    Text(String),
    List(Vec<String>),
}

/// What to do to a setting in one layer's file.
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
    let root = load::find(&options.find).ok().map(|(root, _)| root);
    let mut problems = Vec::new();
    let project = root.as_ref().and_then(|_| match load::load(options) {
        Ok(loaded) => Some(loaded),
        Err(faults) => {
            problems.extend(said(&faults));
            None
        }
    });
    let layers = match &project {
        Some(loaded) => loaded.layers.clone(),
        None => global_layers(options.home.as_deref(), &mut problems),
    };
    let places = Places::new(options.home.as_deref(), root.as_deref());
    let entries = walk::entries(&layers, &places, project.is_some());
    let sources = match &project {
        Some(_) => sources::sources(&layers, &places),
        None => Vec::new(),
    };
    Catalogue {
        files: places.files(),
        root,
        entries,
        sources,
        problems,
    }
}

/// The text of one of this project's config files: a layer's own file, or one of its
/// [`Catalogue::sources`]. Any other path is refused, so the view reads no file it was not given.
/// A layer's own file that is not there yet reads as empty.
pub fn config_file(options: &LoadOptions, path: &Path) -> Result<String, String> {
    let root = load::find(&options.find).ok().map(|(root, _)| root);
    let places = Places::new(options.home.as_deref(), root.as_deref());
    let own = places.files().into_iter().any(|(_, f)| f == path);
    if !own && !config_files(options).iter().any(|f| f == path) {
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

/// Every config file there is for the project `options` finds: each layer's own file, then each
/// file a layer names, such as a boundary's file or an include, each once and in that order. With
/// no project, the home's file alone.
pub fn config_files(options: &LoadOptions) -> Vec<PathBuf> {
    let root = load::find(&options.find).ok().map(|(root, _)| root);
    let places = Places::new(options.home.as_deref(), root.as_deref());
    let mut files: Vec<PathBuf> = places.files().into_iter().map(|(_, f)| f).collect();
    if let Some(loaded) = root.as_ref().and_then(|_| load::load(options).ok()) {
        let named = sources::sources(&loaded.layers, &places);
        files.extend(named.into_iter().map(|s| s.file));
    }
    let mut seen = std::collections::HashSet::new();
    files.retain(|f| f.is_file() && seen.insert(f.clone()));
    files
}

/// The home's file as the one layer, outside a project or when the project does not load.
fn global_layers(home: Option<&Path>, problems: &mut Vec<String>) -> Vec<load::Layer> {
    let Some(home) = home else {
        return Vec::new();
    };
    match load::load_global(home) {
        Ok(global) => vec![load::Layer {
            kind: load::LayerKind::Global,
            file: Some(global.file),
            tree: global.tree,
        }],
        Err(faults) => {
            problems.extend(said(&faults));
            Vec::new()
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

/// Each layer's own file.
#[derive(Debug, Clone)]
struct Places {
    home: Option<PathBuf>,
    root: Option<PathBuf>,
}

impl Places {
    fn new(home: Option<&Path>, root: Option<&Path>) -> Self {
        Self {
            home: home.map(|h| h.join(GLOBAL_FILE)),
            root: root.map(Path::to_path_buf),
        }
    }

    fn file(&self, layer: Layer) -> Option<PathBuf> {
        match layer {
            Layer::Global => self.home.clone(),
            Layer::Project => self.root.as_ref().map(|r| r.join(PROJECT_FILE)),
            Layer::Local => self.root.as_ref().map(|r| r.join(LOCAL_FILE)),
        }
    }

    fn files(&self) -> Vec<(Layer, PathBuf)> {
        let each = Layer::ALL.iter().map(|l| self.file(*l).map(|f| (*l, f)));
        each.flatten().collect()
    }

    /// The layer whose own file this is; `None` for any other file. A boundary's file and the
    /// ignore list are the project's own: they hold the project's values, each in one place.
    fn layer_of(&self, file: &Path) -> Option<Layer> {
        if matches!(
            self.part(file),
            Some(Part::Boundary | Part::Resource | Part::Ignored)
        ) {
            return Some(Layer::Project);
        }
        Layer::ALL
            .into_iter()
            .find(|l| self.file(*l).as_deref() == Some(file))
    }

    /// Which file of the project's `.fastgate/` folder this is.
    fn part(&self, file: &Path) -> Option<Part> {
        Part::of(self.root.as_deref()?, file)
    }
}
