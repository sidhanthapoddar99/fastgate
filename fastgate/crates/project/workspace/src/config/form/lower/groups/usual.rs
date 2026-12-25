//! The group `unit`, which a boundary has when it names none. A file that is a test by its name and
//! that nothing runs would look like a test that passed, so it gets this group, or it is a fault.

use super::made::Made;
use super::{Asked, one, project_of, suites};
use crate::config::de::Sourced;
use crate::config::form::facts::Facts;
use crate::config::form::keys::boundary::{Group, Kind};
use crate::config::form::keys::words::{Language, Text};
use crate::config::form::lower::Model;
use crate::config::form::lower::lane::Lane;
use crate::config::form::lower::out::placed;
use crate::config::keys::target::Runner;
use crate::config::tree::{Node, Value};
use crate::init::tree::{join, within};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const NAME: &str = "unit";

/// The tools whose tests are files.
pub(super) const TOOLS: [Runner; 4] = [Runner::Pytest, Runner::Vitest, Runner::Jest, Runner::Bun];

/// A boundary that says nothing about its tests.
pub(crate) struct Silent<'a> {
    pub(super) lane: &'a Lane<'a>,
    pub(super) language: &'a Sourced<Language>,
}

/// The tests of a boundary that no known tool takes, by the project where they are. `None` is a
/// test in none of the projects.
type Open<'a> = BTreeMap<Option<&'a str>, Vec<String>>;

/// Pre-parsed target fields used to check whether a test file is run by any group without
/// repeatedly walking `Node` tables or allocating `join(cwd, path)` strings.
pub(super) struct TargetCheck<'a> {
    pub(super) boundary: &'a str,
    pub(super) tool: Runner,
    pub(super) cwd: &'a str,
    pub(super) paths: Option<Vec<String>>,
}

impl TargetCheck<'_> {
    pub(super) fn runs(&self, facts: &Facts<'_>, test: &str) -> bool {
        if !within(test, self.cwd) || !facts.takes(self.tool, test) {
            return false;
        }
        self.paths
            .as_ref()
            .is_none_or(|names| names.iter().any(|name| within(test, name)))
    }

    pub(super) fn runs_all(&self, folder: &str) -> bool {
        within(folder, self.cwd) && self.paths.is_none()
    }
}

pub(super) fn target_checks<'a>(model: &'a Model<'_>) -> Vec<TargetCheck<'a>> {
    let Some(table) = model.out.node.at(&["target"]).and_then(Node::table) else {
        return Vec::new();
    };
    table
        .entries
        .values()
        .filter_map(|entry| {
            let target = &entry.node;
            let runner = word(target, "runner");
            let tool = TOOLS.into_iter().find(|t| t.name() == runner)?;
            let cwd = word(target, "cwd");
            let paths = named_files(target).map(|nodes| {
                nodes
                    .iter()
                    .filter_map(|n| match &n.value {
                        Value::String(name) => Some(join(cwd, name)),
                        _ => None,
                    })
                    .collect()
            });
            Some(TargetCheck {
                boundary: word(target, "boundary"),
                tool,
                cwd,
                paths,
            })
        })
        .collect()
}

/// The groups of these boundaries, when all others are made: a test that no tool of the boundary
/// takes may run in one of them.
pub(crate) fn settle(model: &mut Model<'_>, silent: &[Silent<'_>]) {
    let mut open = Vec::new();
    for one in silent {
        let known = |root: &&Text| suites::has_tool(model, one.lane, one.language.value, root);
        let (known, others): (Vec<_>, Vec<_>) = one.lane.roots.iter().partition(known);
        match one.open(model, &known) {
            tests if tests.is_empty() => one.make(model, &known),
            tests => open.push((one, known, others, tests)),
        }
    }
    if !open.is_empty() {
        let checks = target_checks(model);
        let mut faults = Vec::new();
        for (one, known, others, tests) in &mut open {
            for (root, tests) in tests {
                let left = tests.iter().find(|test| {
                    !checks
                        .iter()
                        .any(|c| c.boundary != one.lane.name && c.runs(model.facts, test))
                });
                let Some(test) = left.cloned() else {
                    continue;
                };
                let root = others
                    .iter()
                    .find(|other| Some(other.value.as_str()) == *root);
                match root {
                    // pytest is the only tool of Python. For any other language it would be a guess.
                    Some(root) if one.language.value == Language::Python => known.push(root),
                    _ => faults.push((one.lane.place(), one.way_out(&test, root.is_some()))),
                }
            }
        }
        for (at, why) in faults {
            model.fault(&at, why);
        }
    }
    for (one, known, ..) in &open {
        one.make(model, known);
    }
}

/// Each of these boundaries that has a test which no other group runs, with the first such file,
/// whether or not its tool is known.
pub(crate) fn untested(model: &Model<'_>, silent: &[Silent<'_>]) -> BTreeMap<String, String> {
    let checks = target_checks(model);
    let first = |one: &Silent<'_>| {
        let open = one.open(model, &[]);
        let mut tests = open.values().flatten();
        let left = tests.find(|test| {
            !checks
                .iter()
                .any(|c| c.boundary != one.lane.name && c.runs(model.facts, test))
        });
        Some((one.lane.name.to_owned(), left?.clone()))
    };
    silent.iter().filter_map(first).collect()
}

impl<'a> Silent<'a> {
    fn make(&self, model: &mut Model<'_>, roots: &[&Text]) {
        let group = placed(self.language, Group::default());
        let asked = Asked {
            name: NAME,
            group: &group,
            written: false,
        };
        one(model, self.lane, self.language.value, &asked, roots);
    }

    /// The tests that are in none of the projects `known`. Whoever wrote a command for the tests
    /// has said how they run.
    fn open(&self, model: &Model<'_>, known: &[&Text]) -> Open<'a> {
        let (lane, language) = (self.lane, self.language.value);
        let mut open = Open::new();
        let within_known = |path: &str| known.iter().any(|root| within(path, &root.value));
        let mut own = lane.boundary().custom.values();
        if own.any(|custom| custom.value.kind.value == Kind::Test) {
            return open;
        }
        // The tool runs in a copy of the files, so these stand for none of their own.
        let recipes = Made::of(model, lane, &Group::default());
        if lane.roots.iter().any(|root| recipes.holds(&root.value)) {
            return open;
        }
        // A Rust file is no test by its name, so only a boundary without any package has open ones.
        if language == Language::Rust && !known.is_empty() {
            return open;
        }
        for base in lane
            .globs
            .bases
            .iter()
            .filter(|base| !within_known(&base.path))
        {
            model.facts.each_file(base, &mut |path| {
                if model.facts.shows_test(language, path)
                    && !within_known(path)
                    && lane.globs.holds(path)
                {
                    let root = project_of(&lane.roots, path).map(|root| root.value.as_str());
                    open.entry(root).or_default().push(path.to_owned());
                }
            });
        }
        open.values_mut().for_each(|tests| tests.sort_unstable());
        open
    }

    fn way_out(&self, test: &str, in_project: bool) -> String {
        let name = self.lane.name;
        let how = match self.language.value {
            Language::Rust => {
                "no Cargo package belongs to this boundary. Add the package's `Cargo.toml` to \
                 `paths`"
                    .to_owned()
            }
            _ if !in_project => format!(
                "it is in none of the projects of this boundary. Name the folder where it runs in \
                 `root`, beside {}",
                self.roots()
            ),
            language => format!(
                "no test tool was found. Write `tools: {{ test: vitest }}` in \
                 `.fastgate/languages/{}.yaml`",
                language.word()
            ),
        };
        format!(
            "nothing runs `{test}`, which `{name}` has: {how}, or `test: false` here when \
             fastgate should not run it"
        )
    }

    fn roots(&self) -> String {
        let roots = self
            .lane
            .roots
            .iter()
            .map(|root| format!("`{}`", root.value));
        roots.collect::<Vec<_>>().join(", ")
    }
}

/// `None` when the tool runs every test in its folder.
fn named_files(target: &Node) -> Option<&[Node]> {
    match target.at(&["paths"]).map(|node| &node.value) {
        Some(Value::Array(names)) => Some(names),
        _ => None,
    }
}

fn word<'a>(target: &'a Node, key: &str) -> &'a str {
    match target.at(&[key]).map(|node| &node.value) {
        Some(Value::String(word)) => word,
        _ => "",
    }
}
