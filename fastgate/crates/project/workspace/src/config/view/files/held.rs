//! What is in force for a key, and which other places say something about it.
//!
//! A key without a value of its own can take the one of a wider place, such as a group of tests the
//! one of its boundary. The comment on the key says which place that is.

use super::address::{self, Address};
use super::comment::{Takes, Wider, takes};
use super::shape::{self, Shape};
use super::values::{Values, shown};
use crate::config::form::files::Shelf;
use crate::config::form::keys::words::Language;
use crate::config::tree::source::Source;
use crate::config::tree::{self, Node};
use crate::config::view::schema;
use serde::Serialize;
use serde_json::Value;

/// What is in force for a key.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Held {
    pub value: Value,
    /// Where the value stands, or the nearest part of it.
    pub source: Source,
    /// The key of a wider place, when the value comes from there.
    pub from_key: Option<String>,
    /// The other places that say something, from near to far.
    pub others: Vec<Other>,
}

/// Another place with a value for the same thing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Other {
    pub key: String,
    pub value: Value,
    pub source: Source,
    /// Whether it counts too, as an item of a list that is put together. Else a nearer value won.
    pub counts: bool,
}

/// One place that a value may come from.
struct Place {
    at: Address,
    shape: Shape,
}

impl Place {
    /// What stands here, the value in force first, and then what it beat.
    fn said<'v>(&self, values: &Values<'v>) -> Vec<&'v Node> {
        let names = self.at.names();
        let Some(node) = values.at(&names) else {
            return Vec::new();
        };
        let beaten = values.beaten(&names, node);
        [node].into_iter().chain(beaten).collect()
    }
}

/// What is in force at `at`, and the value that holds when no place says one.
pub(in crate::config::view) fn held(
    values: &Values<'_>,
    at: &Address,
    shape: &Shape,
) -> (Option<Held>, Option<Value>) {
    let places = places(values, at, shape);
    let normal = |place: &Place| Some((from(&places[0], place), place.shape.default.clone()?));
    let normal = places.iter().find_map(normal);
    let default = normal.as_ref().map(|(_, value)| value.clone());
    let together = matches!(takes(&shape.comment), Takes::All(_));
    let normal = normal.map(|(from_key, value)| Held {
        value,
        source: Source::Default,
        from_key,
        others: Vec::new(),
    });
    let said = said(values, &places, together);
    (said.or(normal), default)
}

/// What the files say at `places`, the nearest first. With `together`, the wider values count
/// beside the nearest one.
fn said(values: &Values<'_>, places: &[Place], together: bool) -> Option<Held> {
    let mut held: Option<Held> = None;
    for place in places {
        for (rank, node) in place.said(values).into_iter().enumerate() {
            let value = shown(node, &place.at.names());
            let source = node.source.clone();
            let Some(held) = &mut held else {
                held = Some(Held {
                    value,
                    source,
                    from_key: from(&places[0], place),
                    others: Vec::new(),
                });
                continue;
            };
            held.others.push(Other {
                key: place.at.dotted(),
                source,
                counts: together && rank == 0 && join(&mut held.value, &value),
                value,
            });
        }
    }
    held
}

/// The key of `place`, when it is not the key that was asked for.
fn from(asked: &Place, place: &Place) -> Option<String> {
    (place.at.path != asked.at.path).then(|| place.at.dotted())
}

/// The place `at` and every wider one that its value can come from, from near to far.
fn places(values: &Values<'_>, at: &Address, shape: &Shape) -> Vec<Place> {
    let mut places = vec![Place {
        at: at.clone(),
        shape: shape.clone(),
    }];
    let mut next = 0;
    while let Some(place) = places.get(next) {
        for wider in wider(values, place) {
            if places.iter().all(|known| known.at.path != wider.at.path) {
                places.push(wider);
            }
        }
        next += 1;
    }
    places
}

/// Puts the wider value under the nearer one: the items of a list before its own, and the names of
/// a table that it has not. Anything else is one value, and the nearer one wins.
fn join(near: &mut Value, wide: &Value) -> bool {
    match (near, wide) {
        (Value::Array(near), Value::Array(wide)) => {
            near.splice(0..0, wide.iter().cloned());
            true
        }
        (Value::Object(near), Value::Object(wide)) => {
            for (name, value) in wide {
                near.entry(name).or_insert_with(|| value.clone());
            }
            true
        }
        _ => false,
    }
}

/// The places that the comment on a key names, in order, as far as they have such a key.
fn wider(values: &Values<'_>, place: &Place) -> Vec<Place> {
    let names = place.at.names();
    let (named, alone) = match takes(&place.shape.comment) {
        Takes::First(named) => (named, true),
        Takes::All(named) => (named, false),
    };
    let tables = named
        .into_iter()
        .filter_map(|wider| table(values, &names, wider));
    let paths = tables.flat_map(|table| {
        let key = inside(&names);
        // An option of one kind of check can stand for all kinds together too, as `platform` does.
        let last = &key[key.len().saturating_sub(1)..];
        let below = |key: &[&str]| -> Vec<String> {
            let key = key.iter().map(|name| (*name).to_owned());
            table.iter().cloned().chain(key).collect()
        };
        [Some(below(key)), alone.then(|| below(last))]
    });
    paths.flatten().filter_map(|path| known(&path)).collect()
}

/// The key `path`, if the schema of its file has one.
fn known(path: &[String]) -> Option<Place> {
    let names: Vec<&str> = path.iter().map(String::as_str).collect();
    let at = address::of_path(&names)?;
    let mut files = at.files.iter();
    let shape = files.find_map(|file| shape::find(schema::of(*file), at.inside()).ok())?;
    Some(Place { at, shape })
}

/// The part of a key that a wider place has too: without its file, and without the name of a group
/// of tests, a check, a block or a service.
fn inside<'a>(names: &'a [&'a str]) -> &'a [&'a str] {
    match names {
        [_, _, "test" | "custom" | "blocks" | "services", _, key @ ..] => key,
        [_, _, key @ ..] => key,
        _ => names,
    }
}

/// The table that `wider` means for the key `names`.
fn table(values: &Values<'_>, names: &[&str], wider: Wider) -> Option<Vec<String>> {
    let [shelf, name, ..] = *names else {
        return None;
    };
    let language = |word: &str| Some(vec![Shelf::Languages.name().to_owned(), word.to_owned()]);
    match wider {
        Wider::Checks => Some(vec!["checks".to_owned()]),
        Wider::TypeScript => language(Language::TypeScript.word()),
        Wider::Boundary | Wider::Top => Some(vec![shelf.to_owned(), name.to_owned()]),
        Wider::Language if shelf == Shelf::Languages.name() => language(name),
        Wider::Language => match &values.at(&[shelf, name, "language"])?.value {
            tree::Value::String(word) => language(word),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::view::schema::File;

    /// Each key of `file` below `names`, with its comment.
    fn keys(file: File, names: &[&str], found: &mut Vec<(Vec<String>, String)>) {
        let at = address::of_path(names).expect("a key");
        let Ok(shape) = shape::find(schema::of(file), at.inside()) else {
            return;
        };
        found.push((
            names.iter().map(|&name| name.to_owned()).collect(),
            shape.comment,
        ));
        for key in &shape.keys {
            keys(file, &[names, &[key]].concat(), found);
        }
    }

    /// Each key of every kind of file that names a wider place.
    fn all_keys() -> Vec<(Vec<String>, String)> {
        let mut found = Vec::new();
        for table in [&["test", "a"][..], &["custom", "a"], &[]] {
            let names = [&["boundaries", "api"], table].concat();
            keys(File::Boundary, &names, &mut found);
        }
        keys(
            File::Recipe,
            &["recipes", "types", "blocks", "a"],
            &mut found,
        );
        keys(
            File::Resource,
            &["resources", "db", "services", "a"],
            &mut found,
        );
        for language in Language::ALL {
            keys(
                File::Language(language),
                &["languages", language.word()],
                &mut found,
            );
        }
        found
    }

    #[test]
    fn a_wider_place_that_a_comment_names_has_the_key() {
        let found = all_keys();
        assert!(found.len() > 100, "{found:?}");
        // A boundary's own language says which file is meant, and any of them may have the key.
        let trees = Language::ALL.map(|language| {
            let text = format!("boundaries: {{ api: {{ language: {} }} }}", language.word());
            crate::config::tree::yaml_doc::parse_file(&text, "file.yaml".as_ref()).expect("YAML")
        });
        let missing = found.iter().filter(|(names, comment)| {
            let (Takes::First(named) | Takes::All(named)) = takes(comment);
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let has = |tree| {
                let values = Values::of(tree, None);
                let at = address::of_path(&names).expect("a key");
                let shape = shape::find(schema::of(at.files[0]), at.inside()).expect("a key");
                !wider(&values, &Place { at, shape }).is_empty()
            };
            !named.is_empty() && !trees.iter().any(has)
        });
        let missing: Vec<_> = missing.collect();
        assert!(missing.is_empty(), "no such key there: {missing:#?}");
    }
}
