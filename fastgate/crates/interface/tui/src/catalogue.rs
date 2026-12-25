//! Every setting fastgate reads, as the program hands it to the view: what it does, what it may
//! hold, its value in each place that sets it, and the one in force. The view knows no key: the
//! program walks its own config schema and loaded layers, so a key a new version adds shows here
//! without a change to the view. The view changes a setting only through [`crate::Actions`], which
//! checks and writes the file.

use serde_json::Value as Json;

/// A place a person keeps settings in, each a folder of files with one main file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Layer {
    /// fastgate's home: every project on this machine.
    Global,
    /// The project's `.fastgate/`, committed: everyone who works on it.
    Project,
    /// `.fastgate/local/`, ignored by Git: this checkout alone.
    Local,
}

impl Layer {
    pub const ALL: [Layer; 3] = [Layer::Global, Layer::Project, Layer::Local];

    pub fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Local => "project local",
        }
    }
}

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum From {
    /// Nobody set it; fastgate's own default.
    Default,
    /// One of the files a person edits here.
    Layer(Layer),
    /// A file outside every layer. The view shows its value and never writes to it.
    Other,
    /// An environment variable, named.
    Env(String),
    /// A command-line flag, named.
    Flag(String),
}

/// A value and where it is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    /// As JSON writes it on one line: `true`, `4`, `"2GiB"`, `["a", "b"]`.
    pub value: String,
    pub from: From,
    /// `path:line`, shortened by the view; empty for a default, a variable or a flag.
    pub file: String,
}

/// What a setting may hold, which decides how the view edits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Flag,
    /// A whole number, within these bounds when the schema names them.
    Number {
        min: Option<i64>,
        max: Option<i64>,
    },
    /// Free text, matching this regular expression when the schema names one, such as a size
    /// (`2 GiB`) or a duration (`90s`). `example` shows one value that matches.
    Text {
        pattern: Option<String>,
        example: Option<String>,
    },
    /// One of these values, each with what it means.
    OneOf(Vec<(String, String)>),
    /// A list of strings, such as globs or a command's words.
    List,
    /// A shape the view does not edit, such as a list of tables; it says the file to edit instead.
    Other,
}

/// One setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Dotted, as `fastgate config explain` takes it: `checks.limit`, `api.unit.limit`.
    pub key: String,
    /// The table or the file it is in, for the view's headings: `checks`, `boundary api`,
    /// `language rust`.
    pub group: String,
    /// Its name inside the group: `limit`, `unit.limit`.
    pub name: String,
    /// What it does, from the schema.
    pub about: String,
    pub kind: Kind,
    /// What holds while nothing sets it, as JSON writes it; `None` when nothing does.
    pub default: Option<String>,
    /// The one file of each layer that may hold it, whether or not the file exists yet.
    pub files: Vec<(Layer, String)>,
    /// Its value in each place that sets it, the one in force first.
    pub set: Vec<Held>,
    /// What a person should know before changing it here, such as that a project's boundary must
    /// be committed before passes are kept.
    pub note: Option<String>,
    /// The key `fastgate setup` offers it under, when it does: the view edits it with setup's own
    /// choices and sketches.
    pub setup: Option<String>,
}

impl Entry {
    /// The value in force and where it comes from; `None` when nothing sets it and it has no
    /// default.
    pub fn in_force(&self) -> Option<Held> {
        self.set.first().cloned().or_else(|| {
            self.default.clone().map(|value| Held {
                value,
                from: From::Default,
                file: String::new(),
            })
        })
    }

    /// The file of this layer that may hold it.
    pub fn file(&self, layer: Layer) -> Option<&str> {
        let found = self.files.iter().find(|(l, _)| *l == layer);
        found.map(|(_, file)| file.as_str())
    }

    /// Its value in one layer's file.
    pub fn at(&self, layer: Layer) -> Option<&Held> {
        self.set.iter().find(|h| h.from == From::Layer(layer))
    }
}

/// Every setting, for the project in view or for the machine alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalogue {
    /// The project's root, or `None` outside a project: then only the global layer is shown.
    pub root: Option<String>,
    /// Each layer's main file, whether or not it exists yet.
    pub files: Vec<(Layer, String)>,
    pub entries: Vec<Entry>,
    /// Every other config file: those of the languages, recipes, resources and boundaries, the
    /// skip lists and the `.fastignore` files.
    pub sources: Vec<Source>,
    /// Why some layer could not be read; its settings are then missing, never guessed.
    pub problems: Vec<String>,
}

/// A value as JSON writes it, as a person reads it: yes and no, text without its quotes, a list
/// with commas, and a command as it is typed.
pub(crate) fn readable(key: &str, written: &str) -> String {
    let said = match serde_json::from_str(written) {
        Ok(Json::Bool(on)) => (if on { "yes" } else { "no" }).to_owned(),
        Ok(Json::String(text)) if text.is_empty() => "empty".to_owned(),
        Ok(Json::String(text)) => text,
        Ok(Json::Array(items)) if items.is_empty() => "none".to_owned(),
        Ok(Json::Array(items)) => list(key, &items),
        _ => written.trim().to_owned(),
    };
    // A value over several lines would break the row.
    said.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A command reads as it is typed. Any other list has commas.
fn list(key: &str, items: &[Json]) -> String {
    let name = key.rsplit('.').next().unwrap_or(key);
    let command = matches!(name, "run" | "wrap" | "ready");
    let texts = items.iter().map(|item| match item.as_str() {
        Some(text) if command => crate::copy::quote(text),
        Some(text) => text.to_owned(),
        None => item.to_string(),
    });
    texts
        .collect::<Vec<_>>()
        .join(if command { " " } else { ", " })
}

/// A `path:line` without its line; any other text as it is.
pub(crate) fn without_line(file: &str) -> &str {
    match file.rsplit_once(':') {
        Some((path, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) => path,
        _ => file,
    }
}

/// `file` as a path inside the project at `root`, or `None` when it lies outside.
pub(crate) fn inside<'a>(root: Option<&str>, file: &'a str) -> Option<&'a str> {
    let rest = file.strip_prefix(root?)?;
    rest.strip_prefix(['/', '\\'])
}

/// A config file other than a layer's main one, which the view lists by its path and opens as
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Absolute.
    pub file: String,
    /// What it is, in a few words: `boundary`, `language`, `recipe`, `resource`, `skip list`,
    /// `ignore list`.
    pub role: String,
    /// The layer it belongs to: Project for committed files, Local for a person's own.
    pub layer: Layer,
    /// The dotted keys it sets, such as `api.paths` or `languages.rust.profile`.
    pub keys: Vec<String>,
}

/// A value to save, typed by the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Flag(bool),
    Number(i64),
    Text(String),
    List(Vec<String>),
}

/// What to do to a setting in the file of one layer that may hold it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Set(Value),
    /// Take it out of this file, so the value below it, or the default, is in force again.
    Remove,
}

/// What a save did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The file written.
    pub file: String,
    /// `false` when the file already said so and was left alone.
    pub changed: bool,
    /// What is in force for the key after the save, which may come from a higher place than the
    /// file written, such as an environment variable.
    pub in_force: Option<Held>,
}

/// One coding agent fastgate's skill can be added to, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Integration {
    /// `Claude Code`, `Codex`, `Other agents`.
    pub agent: String,
    /// Each step: what it does, and the command to run, which the view can copy.
    pub steps: Vec<(String, String)>,
}
