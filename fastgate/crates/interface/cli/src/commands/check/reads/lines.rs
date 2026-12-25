//! Which config line makes a target's pass count a file it read. The rule is the one a person
//! is given: a file in the target's own boundary or one it uses goes in that boundary's
//! `include`, which wins over every filter there and counts a file Git ignores too; any other file
//! goes in the target's `reads`, which counts it for that one target wherever it lies. So does a
//! program in Cargo's build folder, because `include` would count it for the whole boundary. A line
//! goes in the boundary's own file: `include` at its top, and `reads` under the target's table.
//!
//! That holds for a config in TOML. In YAML a boundary has no `include`, so every line is the
//! `reads` of the target, which counts a file wherever it lies.
//!
//! A file that a recipe makes needs no such line: the target names the recipe in its `recipes`, and
//! waits for it.

use fastgate_run::verdict_cache::Unclaimed;
use fastgate_workspace::boundary::{Owners, lanes};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::load::boundary_file::path_of;
use fastgate_workspace::config::spot::nested;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// A key in one table of the project's config.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(super) struct Place {
    /// The keys that lead there, such as `test.unit`, or in TOML the table's name as its header
    /// writes it, such as `boundary.front`.
    pub(super) table: String,
    pub(super) key: &'static str,
    /// The table's own name, the boundary's or the target's, to find where the config keeps it.
    #[serde(skip)]
    pub(super) name: String,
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
    /// Whether the file is eligible for automatic tracking on Linux.
    /// An ordinary run can reach its watch limit before it observes the read.
    pub(super) counted_on_linux: bool,
    /// Whether it is a program that Cargo left for others to start, and that nothing counts.
    pub(super) program: bool,
    pub(super) place: Option<Place>,
    /// The recipe that makes it, when the target does not name that one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) recipe: Option<String>,
}

/// The line for one place, and the files it counts, sorted.
#[derive(Debug, Serialize)]
pub(super) struct Line {
    #[serde(flatten)]
    pub(super) place: Place,
    /// The file to add the line to, from the project's folder.
    pub(super) file: PathBuf,
    /// The header the line goes under, without its brackets; `None` for the top of a boundary's
    /// file, above its first header.
    pub(super) section: Option<String>,
    /// What the line names: files, or recipes.
    pub(super) paths: Vec<String>,
    /// The key to add there, in the form of the file.
    pub(super) line: String,
}

impl Line {
    /// The line with what stands above it in the file.
    pub(super) fn lines(&self) -> String {
        match &self.section {
            Some(section) if self.file.extension().is_some_and(|end| end == "yaml") => {
                nested(section, &self.line)
            }
            Some(section) => format!("[{section}]\n{}", self.line),
            None => format!(
                "# at the top of the file, above its first [table]\n{}",
                self.line
            ),
        }
    }
}

/// Where the line that counts each of `files`, which `target` opened, goes.
pub(super) fn found(loaded: &Loaded, target: &str, files: &[Unclaimed]) -> Vec<Found> {
    let project = &loaded.project;
    let spot = loaded.in_yaml().then(|| loaded.spot(target).path);
    let lanes = lanes(project, target);
    let owners = Owners::new(project).ok();
    let others = loaded.config.recipes.made_by_others(target);
    let maker = |file: &Unclaimed| Some(others.maker(file.own.as_deref()?)?.to_owned());
    let waits = || Place {
        table: spot
            .clone()
            .unwrap_or_else(|| format!("target.{}", key(target))),
        key: "recipes",
        name: target.to_owned(),
    };
    let place = |own: &str, program: bool| {
        if let Some(keys) = &spot {
            return Place {
                table: keys.clone(),
                key: "reads",
                name: target.to_owned(),
            };
        }
        let owned = owners
            .as_ref()
            .map(|owners| owners.owners(own))
            .unwrap_or_default();
        match lanes.iter().find(|lane| owned.contains(*lane)) {
            Some(lane) if !program => Place {
                table: format!("boundary.{}", key(lane)),
                key: "include",
                name: lane.clone(),
            },
            _ => Place {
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
        program: file.program,
        place: match maker(file) {
            Some(_) => Some(waits()),
            None => file.own.as_deref().map(|own| place(own, file.program)),
        },
        recipe: maker(file),
    });
    found.collect()
}

/// One line per place, each with every path that goes there, in a fixed order.
pub(super) fn lines(loaded: &Loaded, found: &[Found]) -> Vec<Line> {
    let mut grouped: BTreeMap<&Place, BTreeSet<String>> = BTreeMap::new();
    for file in found {
        if let (Some(place), Some(own)) = (&file.place, &file.own) {
            let named = file.recipe.as_ref().unwrap_or(own);
            grouped.entry(place).or_default().insert(named.clone());
        }
    }
    let line = |(place, paths): (&Place, BTreeSet<String>)| {
        let paths: Vec<String> = paths.into_iter().collect();
        let quoted: Vec<String> = paths.iter().map(|path| quote(path)).collect();
        let (file, section) = match place.key {
            "include" => (path_of(&place.name), None),
            _ => (loaded.spot(&place.name).file, Some(place.table.clone())),
        };
        Line {
            file,
            section,
            line: match loaded.in_yaml() {
                true => format!("{}: [{}]", place.key, quoted.join(", ")),
                false => format!("{} = [{}]", place.key, quoted.join(", ")),
            },
            place: place.clone(),
            paths,
        }
    };
    let mut lines: Vec<Line> = grouped.into_iter().map(line).collect();
    lines.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.place.cmp(&b.place)));
    lines
}

/// `name` as a part of a table header: bare when TOML allows it, quoted otherwise.
fn key(name: &str) -> String {
    let bare = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    match !name.is_empty() && name.chars().all(bare) {
        true => name.to_owned(),
        false => quote(name),
    }
}

/// A string in TOML and in YAML, which JSON's form always is.
fn quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

#[cfg(test)]
mod tests;
