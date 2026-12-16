//! Which config line makes a target's pass count a file it read. The rule is the one a person
//! is given: a file in the target's own boundary or one it uses goes in that boundary's
//! `include`, which wins over every filter there and counts a file Git ignores too; any other file
//! goes in the target's `reads`, which counts it for that one target wherever it lies. A line goes
//! in the file that already holds its table, and a boundary whose `include` lives in its settings
//! file gets the paths in that file's `[include]`, one pattern per line.

use fastgate_run::verdict_cache::Unclaimed;
use fastgate_workspace::boundary::{Owners, lanes};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::load::settings_file::{FILE_NAME, FOLDER};
use fastgate_workspace::config::project::ProjectFile;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// A key in one table of the project's config.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(super) struct Place {
    /// The table's name as its header writes it, such as `boundary.front`.
    pub(super) table: String,
    pub(super) key: &'static str,
    /// The table's own name, the boundary's or the target's, to find where the config keeps it.
    #[serde(skip)]
    name: String,
}

/// One file the audit found, and the place of the line that counts it, `None` for a file outside
/// the project's folder, which no line can name.
#[derive(Debug, Serialize)]
pub(super) struct Found {
    /// Relative to the checkout's top.
    pub(super) path: String,
    /// Relative to the project's folder, where the config's paths begin.
    pub(super) own: Option<String>,
    pub(super) git: &'static str,
    /// Whether an ordinary run on Linux counts the file once a test opens it.
    pub(super) counted_on_linux: bool,
    pub(super) place: Option<Place>,
}

/// The line for one place, and the files it counts, sorted.
#[derive(Debug, Serialize)]
pub(super) struct Line {
    #[serde(flatten)]
    pub(super) place: Place,
    /// The file to add the line to, from the project's folder: the config file that holds the
    /// table, or the boundary's settings file when its `include` lives there.
    pub(super) file: PathBuf,
    /// The section header the line goes under, without its brackets: the table, or `include`
    /// in a settings file.
    pub(super) section: String,
    pub(super) paths: Vec<String>,
    /// The text to add under the section: a TOML key, or one pattern per line.
    pub(super) line: String,
}

/// Where the line that counts each of `files`, which `target` opened, goes.
pub(super) fn found(project: &ProjectFile, target: &str, files: &[Unclaimed]) -> Vec<Found> {
    let lanes = lanes(project, target);
    let owners = Owners::new(project).ok();
    let place = |own: &str| {
        let owned = owners
            .as_ref()
            .map(|owners| owners.owners(own))
            .unwrap_or_default();
        match lanes.iter().find(|lane| owned.contains(*lane)) {
            Some(lane) => Place {
                table: format!("boundary.{}", key(lane)),
                key: "include",
                name: lane.clone(),
            },
            None => Place {
                table: format!("target.{}", key(target)),
                key: "reads",
                name: target.to_owned(),
            },
        }
    };
    let found = files.iter().map(|file| Found {
        path: file.path.clone(),
        own: file.own.clone(),
        git: if file.listed { "listed" } else { "ignored" },
        counted_on_linux: file.watched,
        place: file.own.as_deref().map(place),
    });
    found.collect()
}

/// One line per place, each with every path that goes there, in a fixed order.
pub(super) fn lines(loaded: &Loaded, found: &[Found]) -> Vec<Line> {
    let mut grouped: BTreeMap<&Place, BTreeSet<String>> = BTreeMap::new();
    for file in found {
        if let (Some(place), Some(own)) = (&file.place, &file.own) {
            grouped.entry(place).or_default().insert(own.clone());
        }
    }
    let line = |(place, paths): (&Place, BTreeSet<String>)| {
        let paths: Vec<String> = paths.into_iter().collect();
        match settings_file(loaded, place) {
            Some(file) => Line {
                file,
                section: place.key.to_owned(),
                line: paths.join("\n"),
                place: place.clone(),
                paths,
            },
            None => {
                let quoted: Vec<String> = paths.iter().map(|path| quote(path)).collect();
                Line {
                    file: config_file(loaded, place),
                    section: place.table.clone(),
                    line: format!("{} = [{}]", place.key, quoted.join(", ")),
                    place: place.clone(),
                    paths,
                }
            }
        }
    };
    let mut lines: Vec<Line> = grouped.into_iter().map(line).collect();
    lines.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.place.cmp(&b.place)));
    lines
}

/// The boundary's settings file, when the list the place names is read from it.
fn settings_file(loaded: &Loaded, place: &Place) -> Option<PathBuf> {
    let file: PathBuf = [FOLDER, &place.name, FILE_NAME].iter().collect();
    let list = loaded
        .tree
        .at(&[table_kind(place), &place.name, place.key])?;
    (list.source.file() == Some(file.as_path())).then_some(file)
}

/// The config file that holds the place's table, from the project's folder; the project's own
/// file when the table is in none yet.
fn config_file(loaded: &Loaded, place: &Place) -> PathBuf {
    let table = loaded.tree.at(&[table_kind(place), &place.name]);
    let file = table.and_then(|table| table.source.file());
    let file = file.unwrap_or(&loaded.file);
    let own = file.strip_prefix(&loaded.root).unwrap_or(file);
    own.to_owned()
}

fn table_kind(place: &Place) -> &'static str {
    match place.key {
        "include" => "boundary",
        _ => "target",
    }
}

/// `name` as a part of a table header: bare when TOML allows it, quoted otherwise.
fn key(name: &str) -> String {
    let bare = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    match !name.is_empty() && name.chars().all(bare) {
        true => name.to_owned(),
        false => quote(name),
    }
}

/// A TOML basic string, which JSON's string form always is.
fn quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

#[cfg(test)]
mod tests;
