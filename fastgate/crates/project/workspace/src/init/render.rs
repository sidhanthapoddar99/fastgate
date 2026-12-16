//! The config's text.

use super::{Found, LeftOut, blank};
use crate::config::keys::target::TargetDef;
use std::fmt::Write as _;

/// The keys a person reads first. Every other key follows by its name.
const FIRST: [&str; 6] = ["boundary", "runner", "cwd", "manifest", "source", "command"];

/// The settings every boundary inherits, written out so a reader sees that docs do not count.
const BOUNDARIES: &str = "\n# Settings every boundary inherits. Docs such as Markdown, docs/ and README do not count as inputs.\n[boundaries]\ndocs = \"exclude\"\n";

impl Found {
    /// The text of the config file.
    pub fn config(&self) -> String {
        let mut out = String::from(
            "# Written by `fastgate init`. Paths are relative to this file. `fastgate check` measures it.\n",
        );
        out.push_str(BOUNDARIES);
        if self.lanes.is_empty() {
            out.push_str("\n[boundary.project]\npaths = [\"**\"]\n");
        }
        for lane in &self.lanes {
            let paths = toml::Value::try_from(&lane.paths).expect("path list");
            let _ = writeln!(out, "\n[boundary.{}]\npaths = {paths}", lane.name);
            if !lane.uses.is_empty() {
                let uses = toml::Value::try_from(&lane.uses).expect("dependency list");
                let _ = writeln!(out, "uses = {uses}");
            }
        }
        for found in &self.targets {
            let _ = write!(out, "\n[target.{}]\n{}", found.name, keys(&found.config));
        }
        for left in &self.left_out {
            let _ = write!(out, "\n# Not covered: {}.\n", left.line());
        }
        out
    }
}

impl LeftOut {
    /// The entry on one line, so a name from the project can never end a comment.
    pub fn line(&self) -> String {
        format!("{}: {}", self.at, self.why).replace(char::is_control, " ")
    }
}

/// The keys that the target sets, and none that holds its default.
fn keys(config: &TargetDef) -> String {
    let table = |def: &TargetDef| toml::Table::try_from(def).expect("a target is a TOML table");
    let defaults = table(&blank(config.runner));
    let mut set: Vec<_> = table(config).into_iter().collect();
    set.retain(|(key, value)| key == "runner" || defaults.get(key) != Some(value));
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
