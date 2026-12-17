//! A boundary's own file, `.fastgate/boundaries/<name>.toml`: the boundary's keys at the top, and
//! one `[target.<name>]` for each target that tests it. The file's name is the boundary's, so the
//! file says neither `[boundary.<name>]` nor a target's `boundary`. Its values become the same
//! `boundary.<name>` and `target.<name>` keys every other layer uses, each with its own place.

use super::layers::Found;
use crate::config::keys::project::{NAME_PATTERN, PROJECT_KEYS};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value, join_key};
use fastgate_diag::{Diagnostic, Location, codes};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The folder of the boundaries' files, from the project root.
pub const FOLDER: &str = ".fastgate/boundaries";

/// The file of boundary `name`, from the project root.
pub fn path_of(name: &str) -> PathBuf {
    Path::new(FOLDER).join(format!("{name}.toml"))
}

/// The boundary whose file this path from the project root is.
pub fn name_of(file: &Path) -> Option<&str> {
    let name = file.file_stem()?.to_str()?;
    (path_of(name) == file).then_some(name)
}

/// The keys of a boundary that the whole project has too, under the same name.
const BOTH: [&str; 5] = ["database", "ignore", "include", "selection", "test"];

/// Whether a boundary's file refuses `key` because it is one of the whole project's settings.
fn of_the_project(key: &str) -> bool {
    key != "target" && PROJECT_KEYS.contains(&key) && !BOTH.contains(&key)
}

/// The tree of one boundary's file, `shown` from the project root, as the keys of the merged
/// config. `None` when its name cannot be a boundary's. `targets` holds where each target of the
/// files read before it stands.
pub(super) fn placed(
    shown: &Path,
    tree: Node,
    targets: &mut BTreeMap<String, Source>,
    found: &mut Found,
) -> Option<Node> {
    let name = named(shown, found)?;
    let top = tree.source.clone();
    let Value::Table(table) = tree.value else {
        return None;
    };
    let mut boundary = Node::new(Value::Table(Default::default()), top.clone());
    let mut out = Node::new(Value::Table(Default::default()), top.clone());
    for (key, entry) in table.entries {
        if key == "target" {
            let tested = tested(entry, name, targets, found);
            out.put(&["target"], tested);
        } else if of_the_project(&key) {
            let why = format!(
                "`{key}` is a setting of the whole project, not of one boundary; set it in fastgate.toml"
            );
            found.faults.push(refused(&entry.key_source, &key, why));
        } else {
            boundary.put(&[&key], entry);
        }
    }
    let entry = Entry {
        key_source: top,
        node: boundary,
    };
    out.put(&["boundary", name], entry);
    Some(out)
}

/// The boundary's name, which the file's name gives.
fn named<'a>(shown: &'a Path, found: &mut Found) -> Option<&'a str> {
    let name = shown.file_stem().and_then(|name| name.to_str());
    let valid = |name: &&str| {
        name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let name = name.filter(valid);
    if name.is_none() {
        let why = format!(
            "`{}` is no boundary's name: the file's name is the boundary's and matches `{NAME_PATTERN}`; rename the file",
            shown.display()
        );
        let diag = Diagnostic::error(&codes::config::BOUNDARY_FILE, why);
        found.faults.push(diag.at(Location::file(shown)));
    }
    name
}

/// The file's targets, each belonging to the file's boundary. One that another boundary's file
/// already defines is refused and left out.
fn tested(
    mut entry: Entry,
    boundary: &str,
    targets: &mut BTreeMap<String, Source>,
    found: &mut Found,
) -> Entry {
    let Some(table) = entry.node.table_mut() else {
        return entry;
    };
    table.entries.retain(|name, target| {
        let key = join_key("target", name);
        if let Some(first) = targets.get(name) {
            let why = format!(
                "`{key}` is defined twice: here and at {first}; a target tests one boundary, so keep one of them"
            );
            found.faults.push(refused(&target.key_source, &key, why));
            return false;
        }
        targets.insert(name.clone(), target.key_source.clone());
        if let Some(said) = target.node.take(&["boundary"]) {
            let why = format!(
                "a target in this file tests `{boundary}`, as the file's name says; remove the line"
            );
            found
                .faults
                .push(refused(&said.key_source, &join_key(&key, "boundary"), why));
        }
        let value = Node::new(Value::String(boundary.to_owned()), target.node.source.clone());
        target.node.put(
            &["boundary"],
            Entry {
                key_source: target.key_source.clone(),
                node: value,
            },
        );
        true
    });
    entry
}

fn refused(at: &Source, key: &str, why: String) -> Diagnostic {
    at.place(Diagnostic::error(&codes::config::BOUNDARY_FILE, why), key)
}
