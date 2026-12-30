//! Every key, and those that nothing sets, in every file and every table that this project has.

use super::address::{self, Address};
use super::shape::{self, Shape};
use super::values::{CHECKS, UNIT, Values};
use crate::config::form::files::Shelf;
use crate::config::form::keys::words::Language;
use crate::config::tree::Node;
use crate::config::view::schema::{self, File};
use std::collections::BTreeSet;

/// Every key without a value of its own, with what its schema says about it.
pub(in crate::config::view) fn unset(values: &Values<'_>) -> Vec<(Address, Shape)> {
    let mut found = every(values);
    found.retain(|(at, _)| values.at(&at.names()).is_none());
    found
}

/// Every key of the project's files and of the home's own, with what its schema says about it.
pub(in crate::config::view) fn every(values: &Values<'_>) -> Vec<(Address, Shape)> {
    let mut found: Vec<(Address, Shape)> = Vec::new();
    for names in tables(values) {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let files = match names.is_empty() {
            true => vec![File::Project, File::Home],
            false => address::of_path(&names).map_or_else(Vec::new, |at| at.files),
        };
        for file in files {
            below(values, file, &names, &mut found);
        }
    }
    let mut seen = BTreeSet::new();
    found.retain(|(at, _)| seen.insert(at.dotted()));
    found
}

/// Every key of the home's file for Rust, which it takes whether a project has any Rust or not.
pub(in crate::config::view) fn of_home_rust(values: &Values<'_>) -> Vec<(Address, Shape)> {
    let mut found = Vec::new();
    let file = [Shelf::Languages.name(), Language::Rust.word()];
    below(values, File::HomeRust, &file, &mut found);
    found
}

/// Where a file starts, for each file that says something or that a boundary reads. A boundary
/// without a group of tests has one all the same.
fn tables(values: &Values<'_>) -> Vec<Vec<String>> {
    let mut tables = vec![Vec::new()];
    let mut languages = BTreeSet::new();
    for shelf in Shelf::ALL {
        // The home has a `resources` too, which is no folder of files.
        let folder = values.project.and_then(|tree| tree.at(&[shelf.name()]));
        for (name, node) in entries(folder) {
            if shelf == Shelf::Languages {
                languages.insert(name);
                continue;
            }
            let file = vec![shelf.name().to_owned(), name.to_owned()];
            let word = node.at(&["language"]).map(Node::to_json);
            let word = word.as_ref().and_then(|word| word.as_str());
            let language = word.and_then(Language::of_word);
            if shelf == Shelf::Boundaries && language.is_some() {
                languages.extend(language.map(Language::word));
                if node.at(&CHECKS[..1]).is_none() {
                    let unit = [CHECKS[0].to_owned(), UNIT.to_owned()];
                    tables.push(file.iter().cloned().chain(unit).collect());
                }
            }
            tables.push(file);
        }
    }
    let file = |name: &str| vec![Shelf::Languages.name().to_owned(), name.to_owned()];
    tables.extend(languages.into_iter().map(file));
    tables
}

fn entries(node: Option<&Node>) -> impl Iterator<Item = (&str, &Node)> {
    let table = node.and_then(Node::table).into_iter();
    let entries = table.flat_map(|table| &table.entries);
    entries.map(|(name, entry)| (name.as_str(), &entry.node))
}

/// The keys of the table `names` in `file`, and those of the tables inside it.
fn below(values: &Values<'_>, file: File, names: &[&str], found: &mut Vec<(Address, Shape)>) {
    let find = |names: &[&str]| {
        let at = match names.is_empty() {
            true => {
                return shape::find(schema::of(file), &[])
                    .ok()
                    .map(|shape| (None, shape));
            }
            false if matches!(file, File::Project | File::Home) => address::at_the_top(names),
            false => address::of_path(names)?,
        };
        let shape = shape::find(schema::of(file), at.inside()).ok()?;
        Some((Some(at), shape))
    };
    let Some((_, table)) = find(names) else {
        return;
    };
    let node = values.at(names);
    // A table of names has only the ones that somebody wrote.
    // A project rule has just one of several shapes. Only offer the fields of the rule as written.
    let inner: Vec<&str> = match table.keys.is_empty() || file == File::Rules {
        true => entries(node).map(|(name, _)| name).collect(),
        false => table.keys.iter().map(String::as_str).collect(),
    };
    for name in inner {
        let names = [names, &[name]].concat();
        let Some((Some(at), shape)) = find(&names) else {
            continue;
        };
        match values.at(&names) {
            None if shape.kind != "table" => found.push((at, shape)),
            Some(node) if node.table().is_none() => found.push((at, shape)),
            _ => below(values, file, &names, found),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tree::yaml_doc::parse_file;

    /// `resources` is a folder of the project and a key of the home, and only the folder has files.
    #[test]
    fn a_setting_of_the_home_is_no_file_of_the_project() {
        let parse = |text: &str| parse_file(text, "file.yaml".as_ref()).expect("YAML");
        let project = parse("recipes: { types: { run: [just] } }");
        let home = parse("resources: { container-memory: 512MiB }");
        let unset = unset(&Values::of(&project, Some(&home)));
        let keys: Vec<String> = unset.iter().map(|(at, _)| at.dotted()).collect();
        let below = |name: &str| keys.iter().any(|key| key.starts_with(name));
        assert!(below("recipes.types."), "{keys:?}");
        assert!(!below("resources.container-memory."), "{keys:?}");
    }
}
