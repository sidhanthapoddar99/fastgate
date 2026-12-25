//! The keys that nothing sets, in every file and every table that this project has.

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

/// Where a file starts, for each file that says something or that a boundary reads. A boundary
/// without a group of tests has one all the same.
fn tables(values: &Values<'_>) -> Vec<Vec<String>> {
    let mut tables = vec![Vec::new()];
    let mut languages = BTreeSet::new();
    for shelf in Shelf::ALL {
        for (name, node) in entries(values.at(&[shelf.name()])) {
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

/// The keys of the table `names` in `file` that nothing sets, and those of the tables inside it.
fn below(values: &Values<'_>, file: File, names: &[&str], found: &mut Vec<(Address, Shape)>) {
    let find = |names: &[&str]| {
        let mut at = match names.is_empty() {
            true => return shape::find(schema::of(file), &[]).ok().map(|shape| (None, shape)),
            false => address::of_path(names)?,
        };
        at.files = vec![file];
        let shape = shape::find(schema::of(file), at.inside()).ok()?;
        Some((Some(at), shape))
    };
    let Some((_, table)) = find(names) else {
        return;
    };
    let node = values.at(names);
    // A table of names has only the ones that somebody wrote.
    let inner: Vec<&str> = match table.keys.is_empty() {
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
            Some(node) if node.table().is_none() => {}
            _ => below(values, file, &names, found),
        }
    }
}
