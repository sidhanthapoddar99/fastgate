//! One settings file turned into a config layer that sets exactly the keys the TOML points at.

use super::parse::{self, LISTS, Line, Parsed, SETTINGS};
use super::{Declared, FILE_NAME, FILE_WORD, FOLDER, SETTINGS_WORD, at_key, at_line, pattern};
use crate::config::load::layers::{Found, shown};
use crate::config::load::{Layer, LayerKind};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value, join_key, toml_doc};
use fastgate_diag::codes::config::{BOUNDARY_SETTINGS, SETTINGS_FILE_BAD};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The file of boundary `name` as a layer, with every disagreement with the TOML refused. `None`
/// when nothing in it could be placed.
pub(super) fn layer(
    root: &Path,
    name: &str,
    file: &Path,
    text: &str,
    said: &Declared,
    found: &mut Found,
) -> Option<Layer> {
    let place = Place {
        file: shown(root, file),
        name,
    };
    let (parsed, faults) = parse::parse(text);
    for (line, why) in faults {
        found
            .faults
            .push(at_line(&place.file, line, &SETTINGS_FILE_BAD, why));
    }
    let mut tree = Node::new(Value::Table(Default::default()), place.at(1));
    lists(&place, &parsed, said, &mut tree, found);
    settings(&place, &parsed, said, &mut tree, found);
    missing(&place, &parsed, said, found);
    (!tree.is_empty_table()).then(|| Layer {
        kind: LayerKind::Include,
        file: Some(file.to_path_buf()),
        tree,
    })
}

/// The file's place, shown from the project root, and its boundary.
struct Place<'a> {
    file: PathBuf,
    name: &'a str,
}

impl Place<'_> {
    fn at(&self, line: u32) -> Source {
        Source::File {
            file: self.file.clone(),
            line,
            column: 1,
        }
    }

    fn key(&self, key: &str) -> String {
        join_key(&join_key("boundary", self.name), key)
    }

    /// Sets `key` of this boundary in the layer's tree.
    fn put(&self, tree: &mut Node, key: &str, line: u32, node: Node) {
        let entry = Entry {
            key_source: self.at(line),
            node,
        };
        tree.put(&["boundary", self.name, key], entry);
    }

    /// Why a value in the file that the TOML does not point at is refused.
    fn unread(&self, said: &Declared, key: &str, what: &str, word: &str) -> String {
        let at = self.key(key);
        if said.values.contains_key(key) {
            format!(
                "{what} is set both here and in the TOML at `{at}`; keep one, and to keep this one write `{key} = \"{word}\"` in `[boundary.{}]`",
                self.name
            )
        } else {
            format!(
                "{what} is read by nothing: `{at}` does not say `\"{word}\"`; add `{key} = \"{word}\"` to `[boundary.{}]` or remove it here",
                self.name
            )
        }
    }
}

/// Each list section the TOML points at, as the globs of its lines in order.
fn lists(place: &Place<'_>, parsed: &Parsed, said: &Declared, tree: &mut Node, found: &mut Found) {
    for key in LISTS {
        let Some(section) = parsed.sections.get(key) else {
            continue;
        };
        let pointed = said.pointers.get(key).is_some_and(|p| p.word == FILE_WORD);
        if !pointed {
            let why = place.unread(said, key, &format!("`[{key}]`"), FILE_WORD);
            found.faults.push(at_line(
                &place.file,
                section.header,
                &BOUNDARY_SETTINGS,
                why,
            ));
            continue;
        }
        let items = globs(place, &section.lines, found);
        let node = Node::new(Value::Array(items), place.at(section.header));
        place.put(tree, key, section.header, node);
    }
}

/// The globs of a list's lines. A `!` line takes back what the lines before it matched, so a
/// plain line after one would need Git's last-match order, which the boundary lists do not keep:
/// it is refused, and the fix is to move the `!` lines last.
fn globs(place: &Place<'_>, lines: &[Line], found: &mut Found) -> Vec<Node> {
    let mut out = Vec::new();
    let mut negated_at = None;
    for line in lines {
        let globs = match pattern::globs(&line.text) {
            Ok(globs) => globs,
            Err(why) => {
                let why = format!("`{}`: {why}", line.text);
                found
                    .faults
                    .push(at_line(&place.file, line.number, &SETTINGS_FILE_BAD, why));
                continue;
            }
        };
        let negated = line.text.starts_with('!');
        match (negated, negated_at) {
            (true, None) => negated_at = Some(line.number),
            (false, Some(first)) => {
                let why = format!(
                    "`{}` comes after the `!` line on line {first}; write every `!` line after the lines it takes back",
                    line.text
                );
                found
                    .faults
                    .push(at_line(&place.file, line.number, &SETTINGS_FILE_BAD, why));
                continue;
            }
            _ => {}
        }
        for glob in globs {
            let mut node = Node::new(Value::String(glob), place.at(line.number));
            node.local_index = Some(out.len());
            out.push(node);
        }
    }
    out
}

/// Each `[settings]` line the TOML points at, as the value it holds.
fn settings(
    place: &Place<'_>,
    parsed: &Parsed,
    said: &Declared,
    tree: &mut Node,
    found: &mut Found,
) {
    let mut seen = BTreeSet::new();
    for setting in &parsed.settings {
        let (key, line) = (setting.key.as_str(), setting.line);
        let why = if LISTS.contains(&key) {
            Some(format!(
                "`{key}` is a list; give it its own `[{key}]` section"
            ))
        } else if !seen.insert(key) {
            Some(format!("`{key}` is given twice in `[{SETTINGS}]`"))
        } else if !said
            .pointers
            .get(key)
            .is_some_and(|p| p.word == SETTINGS_WORD)
        {
            Some(place.unread(said, key, &format!("`{key}`"), SETTINGS_WORD))
        } else {
            None
        };
        match why {
            Some(why) => found
                .faults
                .push(at_line(&place.file, line, &BOUNDARY_SETTINGS, why)),
            None => place.put(tree, key, line, value(&setting.value, place.at(line))),
        }
    }
}

/// A setting's value: a TOML value when it reads as one, such as `3`, `true` or `["a"]`, else
/// the text itself, such as `include`. The typed reader then checks it like any other value.
fn value(text: &str, source: Source) -> Node {
    let parsed = toml_doc::parse(&format!("v = {text}"), Path::new(""))
        .ok()
        .and_then(|mut doc| doc.take(&["v"]));
    match parsed {
        Some(entry) => relocate(entry.node, &source),
        None => Node::new(Value::String(text.to_owned()), source),
    }
}

/// The node with every place set to the line of the file it came from.
fn relocate(mut node: Node, source: &Source) -> Node {
    node.source = source.clone();
    match &mut node.value {
        Value::Array(items) => {
            for item in items.iter_mut() {
                *item = relocate(std::mem::replace(item, Node::empty_table()), source);
            }
        }
        Value::Table(table) => {
            for entry in table.entries.values_mut() {
                entry.key_source = source.clone();
                entry.node = relocate(
                    std::mem::replace(&mut entry.node, Node::empty_table()),
                    source,
                );
            }
        }
        _ => {}
    }
    node
}

/// Each pointer whose section or setting the file lacks.
fn missing(place: &Place<'_>, parsed: &Parsed, said: &Declared, found: &mut Found) {
    let set: BTreeSet<&str> = parsed.settings.iter().map(|s| s.key.as_str()).collect();
    for (key, pointer) in &said.pointers {
        let there = if pointer.word == FILE_WORD {
            parsed.sections.contains_key(key.as_str())
        } else {
            set.contains(key.as_str())
        };
        if !there {
            let at = place.key(key);
            let what = if pointer.word == FILE_WORD {
                format!("`[{key}]` section")
            } else {
                format!("`{key} = ...` line in `[{SETTINGS}]`")
            };
            let why = format!(
                "`{at}` says `\"{}\"`, but `{FOLDER}/{}/{FILE_NAME}` has no {what}",
                pointer.word, place.name
            );
            found.faults.push(at_key(&pointer.source, &at, why));
        }
    }
}
