//! The config's files.

use super::links::Lane;
use super::project_folder::NewFile;
use super::{Found, LeftOut, Target, blank};
use crate::config::keys::target::TargetDef;
use std::fmt::Write as _;

/// The keys a person reads first. Every other key follows by its name.
const FIRST: [&str; 5] = ["runner", "cwd", "manifest", "source", "command"];

/// The settings every boundary inherits, written out so a reader sees that docs do not count.
const BOUNDARIES: &str = "\n# Settings every boundary inherits. Docs such as Markdown, docs/ and README do not count as inputs.\n[boundaries]\ndocs = \"exclude\"\n";

impl Found {
    /// The text of `fastgate.toml`: the settings of the whole project.
    pub fn config(&self) -> String {
        let mut out = String::from(
            "# Written by `fastgate init`: the settings of the whole project. Each boundary and its targets\n# are in .fastgate/boundaries/<name>.toml. `fastgate check` measures them.\n",
        );
        out.push_str(BOUNDARIES);
        for left in &self.left_out {
            let _ = write!(out, "\n# Not covered: {}.\n", left.line());
        }
        out
    }

    /// One file for each boundary, with the targets that test it.
    pub fn boundary_files(&self) -> Vec<NewFile> {
        let mut files: Vec<_> = self.lanes.iter().map(|lane| self.boundary(lane)).collect();
        if files.is_empty() {
            files.push(NewFile::boundary(
                "project",
                "paths = [\"**\"]\n".to_owned(),
            ));
        }
        files
    }

    fn boundary(&self, lane: &Lane) -> NewFile {
        let mut out = format!("paths = {}\n", list(&lane.paths));
        if !lane.uses.is_empty() {
            let _ = writeln!(out, "uses = {}", list(&lane.uses));
        }
        let tests = |target: &&Target| {
            let of = target.config.boundary.as_ref();
            of.is_some_and(|of| of.value == lane.name)
        };
        for found in self.targets.iter().filter(tests) {
            let _ = write!(out, "\n[target.{}]\n{}", found.name, keys(&found.config));
        }
        NewFile::boundary(&lane.name, out)
    }
}

/// A list of text: several items stand one per line, because a person adds and removes lines.
fn list<'a>(items: impl IntoIterator<Item = &'a String>) -> String {
    let quoted = |item: &String| toml::Value::from(item.as_str()).to_string();
    let items: Vec<_> = items.into_iter().map(quoted).collect();
    match items.as_slice() {
        [] => "[]".to_owned(),
        [only] => format!("[{only}]"),
        _ => format!("[\n    {},\n]", items.join(",\n    ")),
    }
}

impl LeftOut {
    /// The entry on one line, so a name from the project can never end a comment.
    pub fn line(&self) -> String {
        format!("{}: {}", self.at, self.why).replace(char::is_control, " ")
    }
}

/// The keys that the target sets, and none that holds its default or that its file's name says.
fn keys(config: &TargetDef) -> String {
    let table = |def: &TargetDef| toml::Table::try_from(def).expect("a target is a TOML table");
    let defaults = table(&blank(config.runner));
    let mut set: Vec<_> = table(config).into_iter().collect();
    set.retain(|(key, value)| {
        key != "boundary" && (key == "runner" || defaults.get(key) != Some(value))
    });
    set.sort_by_key(|(key, _)| {
        FIRST
            .iter()
            .position(|first| first == key)
            .unwrap_or(FIRST.len())
    });
    set.iter()
        .map(|(key, value)| format!("{key} = {value}\n"))
        .collect()
}
