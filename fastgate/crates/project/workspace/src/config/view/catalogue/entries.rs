//! Every key that a file may hold, with its value in each place.

use super::kind::Takes;
use super::places::{self, Places};
use super::{Entry, Held, Kind, Layer, Origin, State};
use crate::config::form::files::Shelf;
use crate::config::tree::Node;
use crate::config::tree::source::Source;
use crate::config::view::files::address::Address;
use crate::config::view::files::comment::unwrap;
use crate::config::view::files::shape::{self, Shape};
use crate::config::view::files::unset::{every, of_home_rust};
use crate::config::view::files::{Values, dotted, held as wider, is_masked, shown};
use crate::config::view::schema;
use serde_json::Value as Json;
use std::collections::BTreeSet;

/// Every setting that some layer may hold, each once, the files with a name in the order of their
/// folders.
pub(super) fn entries(state: &State, places: &Places) -> Vec<Entry> {
    let values = state.values();
    let mut found = every(&values);
    found.extend(of_home_rust(&values));
    let mut seen = BTreeSet::new();
    found.retain(|(at, _)| seen.insert(at.dotted()));
    found.sort_by(|(a, _), (b, _)| a.names().cmp(&b.names()));
    let entries = found.iter();
    entries
        .filter_map(|(at, shape)| entry(&values, places, at, shape))
        .collect()
}

fn entry(values: &Values<'_>, places: &Places, at: &Address, shape: &Shape) -> Option<Entry> {
    let layers = Layer::ALL.into_iter();
    let files = layers.filter_map(|layer| Some((layer, places.holder(layer, at)?.1)));
    let files: Vec<_> = files.collect();
    let (first, _) = files.first()?;
    let names = at.names();
    let set = values.set(&names);
    let kind = kind(*first, at, &set)?;
    // A table whose names nobody wrote yet has nothing to show and nothing to change.
    if set.is_empty() && shape.kind == TABLE_OF_NAMES {
        return None;
    }
    let (group, name) = group(at);
    let (default, note) = default(values, at, shape, set.is_empty());
    Some(Entry {
        key: at.dotted(),
        group,
        name,
        about: unwrap(&shape.comment),
        default: default.as_ref().map(|value| line(value, &kind)),
        files,
        set: set
            .into_iter()
            .map(|node| held(places, node, &names, &kind))
            .collect(),
        kind,
        note,
    })
}

const TABLE_OF_NAMES: &str = "table of names";

/// What a person edits the key as. A value that the view would not write back as it is, such as a
/// secret or a list of tables, is changed in its file.
pub(super) fn kind(layer: Layer, at: &Address, set: &[&Node]) -> Option<Kind> {
    let file = places::kind(layer, at)?;
    let takes = Takes::of(file, at.inside());
    let names = at.names();
    let fits = |node: &&Node| takes.holds(&node.to_json()) && !is_masked(node, &names);
    Some(match set.iter().all(fits) {
        true => takes.kind(),
        false => Kind::Other,
    })
}

/// The value that holds when no place sets the key, and a word about the place it comes from when
/// that is another key.
fn default(
    values: &Values<'_>,
    at: &Address,
    shape: &Shape,
    unset: bool,
) -> (Option<Json>, Option<String>) {
    let (held, normal) = wider::held(values, at, shape);
    let taken = held.filter(|held| unset && held.from_key.is_some());
    let Some(taken) = taken else {
        return (normal, None);
    };
    let from = taken.from_key.unwrap_or_default();
    let note = format!("Nothing sets it here, so it has the value of `{from}`.");
    (Some(taken.value), Some(note))
}

/// What the key belongs to, and its name in there.
fn group(at: &Address) -> (String, String) {
    let names = at.names();
    let (outside, inside) = names.split_at(at.outside);
    let shelf = |name: &str| Shelf::ALL.into_iter().find(|shelf| shelf.name() == name);
    if let [folder, name] = outside
        && let Some(shelf) = shelf(folder)
    {
        let group = format!("{} {name}", word(shelf));
        // The table of a boundary's checks is no part of the key.
        let whole = at.dotted();
        let file = dotted(outside);
        let rest = whole.strip_prefix(&file).unwrap_or(&whole);
        return (group, rest.trim_start_matches('.').to_owned());
    }
    match inside {
        [table, rest @ ..] if !rest.is_empty() => ((*table).to_owned(), dotted_plain(rest)),
        _ => ("top level".to_owned(), at.dotted()),
    }
}

fn dotted_plain(names: &[&str]) -> String {
    let join = |key: String, name: &&str| crate::config::tree::join_key(&key, name);
    names.iter().fold(String::new(), join)
}

/// What one file of the folder is called.
pub(super) const fn word(shelf: Shelf) -> &'static str {
    match shelf {
        Shelf::Languages => "language",
        Shelf::Recipes => "recipe",
        Shelf::Resources => "resource",
        Shelf::Boundaries => "boundary",
        Shelf::Rules => "rules",
    }
}

/// A value of a place, as the view shows it.
fn held(places: &Places, node: &Node, names: &[&str], kind: &Kind) -> Held {
    let (origin, file) = match &node.source {
        Source::Env { var } => (Origin::Env(var.clone()), String::new()),
        Source::Flag { flag } => (Origin::Flag(flag.clone()), String::new()),
        Source::Default => (Origin::Default, String::new()),
        Source::File { file, line, .. } => {
            let file = places.absolute(file);
            let layer = places.layer_of(&file);
            let origin = layer.map_or(Origin::Other, Origin::Layer);
            (origin, format!("{}:{line}", file.display()))
        }
    };
    Held {
        value: line(&shown(node, names), kind),
        origin,
        file,
    }
}

/// The value in force at `at`, whichever place it comes from.
pub(super) fn in_force(values: &Values<'_>, places: &Places, at: &Address) -> Option<Held> {
    let names = at.names();
    let set = values.set(&names);
    let layer = Layer::ALL
        .into_iter()
        .find(|l| places::kind(*l, at).is_some())?;
    let kind = kind(layer, at, &set)?;
    if let Some(node) = set.first() {
        return Some(held(places, node, &names, &kind));
    }
    let shape = shape::find(schema::of(places::kind(layer, at)?), at.inside()).ok()?;
    let (default, _) = default(values, at, &shape, true);
    default.map(|value| Held {
        value: line(&value, &kind),
        origin: Origin::Default,
        file: String::new(),
    })
}

/// The value as JSON writes it on one line. A list of tables is its count, because it is edited in
/// its file.
fn line(value: &Json, kind: &Kind) -> String {
    match value {
        Json::Array(items) if *kind == Kind::Other && items.iter().any(Json::is_object) => {
            let word = if items.len() == 1 { "entry" } else { "entries" };
            format!("{} {word}", items.len())
        }
        Json::Array(items) => {
            let items: Vec<String> = items.iter().map(|item| line(item, kind)).collect();
            format!("[{}]", items.join(", "))
        }
        other => other.to_string(),
    }
}
