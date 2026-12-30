//! The project's own rules, resolved from the shared files without scanning the project.

mod captures;

use super::names::check_name;
use super::resolve::location;
use crate::config::de::{self, Sink, Sourced};
use crate::config::form::files::Shelf;
use crate::config::form::keys::rules::{InspectLevel, Rule};
use crate::config::form::keys::words::{Text, Texts};
use crate::config::form::typed;
use crate::config::tree::{Node, join_key};
use captures::{Names, Role};
pub use captures::{Part, Template};
use fastgate_diag::{Diagnostic, Location, Result, codes};
use std::collections::BTreeMap;

/// All rules in the project, keyed by their unique names.
pub type ProjectRules = BTreeMap<String, ProjectRule>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRule {
    pub at: Location,
    pub level: InspectLevel,
    pub why: String,
    pub instead: Option<String>,
    pub except: Vec<Exception>,
    pub kind: RuleKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exception {
    pub at: Location,
    pub path: Template,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleKind {
    Folder {
        folder: Template,
        contents: Contents,
    },
    ForEach {
        file: Template,
        /// Both `value` and `reads` are empty when each file supplies one match.
        value: Vec<String>,
        reads: Template,
        needs: Vec<Template>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contents {
    Only(Vec<Template>),
    Never(Vec<Template>),
}

/// Read each rule independently so a fault in one never hides a fault in another.
pub(in crate::config) fn read(tree: &Node, faults: &mut Vec<Diagnostic>) -> ProjectRules {
    let mut project = ProjectRules::new();
    for (file, node) in typed::named(tree, Shelf::Rules) {
        let key = join_key(Shelf::Rules.name(), file);
        let Some(table) = node.table() else { continue };
        for (name, entry) in &table.entries {
            let key = join_key(&key, name);
            let Some(at) = definition(&entry.node, &key, faults) else {
                continue;
            };
            check_name(name, &at, "rule", faults);
            if let Some(first) = project.get(name) {
                let file = first.at.file.display();
                let why = format!("rule `{name}` already exists in {file}, give it another name");
                faults.push(at.diagnostic(&codes::config::BAD_NAME, why));
                continue;
            }
            match resolve(&at, faults) {
                Ok(rule) => {
                    project.insert(name.clone(), rule);
                }
                Err(fault) => faults.push(*fault),
            }
        }
    }
    project
}

fn definition(node: &Node, key: &str, faults: &mut Vec<Diagnostic>) -> Option<Sourced<Rule>> {
    for field in ["never-uses", "never-says"] {
        if let Some(entry) = node.entry(&[field]) {
            let why = format!(
                "fastgate can't check `{field}` yet. Use a project script or a linter for now."
            );
            let fault = Diagnostic::error(&codes::config::BAD_VALUE, why);
            faults.push(entry.key_source.place(fault, &join_key(key, field)));
            return None;
        }
    }
    let sink = Sink::default();
    let rule = de::read(node, key, &sink);
    faults.extend(sink.into_diagnostics());
    rule
}

fn resolve(at: &Sourced<Rule>, faults: &mut Vec<Diagnostic>) -> Result<ProjectRule> {
    let mut names = Names::default();
    let kind = kind(at, &mut names)?;
    let mut except = Vec::new();
    for entry in &at.value.except {
        except.push(Exception {
            at: location(&entry.path, faults),
            path: names.path(&entry.path, Role::Use)?,
            reason: nonempty(&entry.reason)?,
        });
    }
    Ok(ProjectRule {
        at: location(at, faults),
        level: at.value.level,
        why: nonempty(&at.value.why)?,
        instead: at.value.instead.as_ref().map(nonempty).transpose()?,
        except,
        kind,
    })
}

fn kind(at: &Sourced<Rule>, names: &mut Names) -> Result<RuleKind> {
    let rule = &at.value;
    let folder = (&rule.folder, &rule.holds_only, &rule.holds_never);
    let mixed = || {
        let why =
            "choose `folder` with either `holds-only` or `holds-never`, or `for-each` with `needs`";
        at.diagnostic(&codes::config::BAD_VALUE, why).boxed()
    };
    match (folder, &rule.for_each, &rule.needs) {
        ((Some(folder), only, never), None, None) => {
            let folder = names.path(folder, Role::Bind)?;
            let contents = match (only, never) {
                (Some(list), None) => Contents::Only(paths(list, names, Role::Use)?),
                (None, Some(list)) => Contents::Never(paths(list, names, Role::Use)?),
                _ => return Err(mixed()),
            };
            Ok(RuleKind::Folder { folder, contents })
        }
        ((None, None, None), Some(source), Some(needs)) => {
            let file = names.path(&source.file, Role::Bind)?;
            let (value, reads) = match (&source.value, &source.reads) {
                (None, None) => (Vec::new(), Vec::new()),
                (Some(value), Some(reads)) => (key(value)?, names.text(reads, Role::Bind)?),
                (Some(at), None) | (None, Some(at)) => {
                    let why = "give `value` and `reads` together or omit both to check each file";
                    return Err(at.diagnostic(&codes::config::BAD_VALUE, why).boxed());
                }
            };
            Ok(RuleKind::ForEach {
                file,
                value,
                reads,
                needs: paths(needs, names, Role::Need)?,
            })
        }
        _ => Err(mixed()),
    }
}

fn paths(list: &Sourced<Texts>, names: &mut Names, role: Role) -> Result<Vec<Template>> {
    if list.value.is_empty() {
        return Err(list
            .diagnostic(&codes::config::BAD_VALUE, "list at least one path")
            .boxed());
    }
    list.value.iter().map(|at| names.path(at, role)).collect()
}

fn nonempty(text: &Text) -> Result<String> {
    if text.value.trim().is_empty() {
        return Err(text
            .diagnostic(&codes::config::BAD_VALUE, "write a nonempty value")
            .boxed());
    }
    Ok(text.value.clone())
}

fn key(text: &Text) -> Result<Vec<String>> {
    let parts = text.value.split('.');
    let invalid = |part: &str| part.trim().is_empty() || part.contains(['<', '>']);
    if parts.clone().any(invalid) {
        let why = "write a dotted key, such as `package.name`";
        return Err(text.diagnostic(&codes::config::BAD_VALUE, why).boxed());
    }
    Ok(parts.map(str::to_owned).collect())
}
