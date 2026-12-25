//! Which config line makes a target's pass count a file it read: the `reads` of the target, which
//! counts a file for that one target wherever it lies, also one that Git ignores. The line goes in
//! the boundary's own file, under the target's keys.
//!
//! A file that a recipe makes needs no such line: the target names the recipe in its `recipes`, and
//! waits for it.

use fastgate_run::verdict_cache::Unclaimed;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::spot::nested;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// The keys that count a file or name a recipe.
const READS: &str = "reads";
const RECIPES: &str = "recipes";

/// The `reads` of one target in the project's config.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(super) struct Place {
    /// The keys that lead to the target, such as `test.unit`.
    pub(super) table: String,
    pub(super) key: &'static str,
    /// The target's name, to find where the config keeps it.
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
    /// The keys that the line goes under.
    pub(super) section: String,
    /// What the line names: files, or recipes.
    pub(super) paths: Vec<String>,
    /// The key to add there, with its value.
    pub(super) line: String,
}

impl Line {
    /// The line with the keys that stand above it in the file.
    pub(super) fn lines(&self) -> String {
        nested(&self.section, &self.line)
    }
}

/// Where the line that counts each of `files`, which `target` opened, goes.
pub(super) fn found(loaded: &Loaded, target: &str, files: &[Unclaimed]) -> Vec<Found> {
    let table = loaded.spot(target).path;
    let place = Place {
        table: table.clone(),
        key: READS,
        name: target.to_owned(),
    };
    let others = loaded.config.recipes.made_by_others(target);
    let maker = |file: &Unclaimed| Some(others.maker(file.own.as_deref()?)?.to_owned());
    let waits = || Place {
        table: table.clone(),
        key: RECIPES,
        name: target.to_owned(),
    };
    let found = files.iter().map(|file| {
        let recipe = maker(file);
        let place = match &recipe {
            Some(_) => Some(waits()),
            None => file.own.as_ref().map(|_| place.clone()),
        };
        Found {
            path: file.path.clone(),
            own: file.own.clone(),
            git: if file.listed { "listed" } else { "ignored" },
            counted_on_linux: file.watched,
            program: file.program,
            place,
            recipe,
        }
    });
    found.collect()
}

/// One line per place, each with every path that goes there, in a fixed order.
pub(super) fn lines(loaded: &Loaded, found: &[Found]) -> Vec<Line> {
    let mut grouped: BTreeMap<&Place, BTreeSet<&str>> = BTreeMap::new();
    for file in found {
        if let (Some(place), Some(own)) = (&file.place, &file.own) {
            let named = file.recipe.as_deref().unwrap_or(own.as_str());
            grouped.entry(place).or_default().insert(named);
        }
    }
    let line = |(place, paths): (&Place, BTreeSet<&str>)| {
        let quoted: Vec<String> = paths.iter().map(|path| quote(path)).collect();
        Line {
            file: loaded.spot(&place.name).file,
            section: place.table.clone(),
            line: format!("{}: [{}]", place.key, quoted.join(", ")),
            place: place.clone(),
            paths: paths.into_iter().map(str::to_owned).collect(),
        }
    };
    let mut lines: Vec<Line> = grouped.into_iter().map(line).collect();
    lines.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.place.cmp(&b.place)));
    lines
}

/// A string in YAML, which JSON's form always is.
fn quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

#[cfg(test)]
mod tests;
