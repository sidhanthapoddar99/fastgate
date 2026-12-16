//! A boundary's settings file, `.fastgate/boundaries/<name>/settings`: long lists and settings
//! kept out of `fastgate.toml`. A key of `[boundary.<name>]` set to `"fastgate.file"` reads its
//! list from the file's section of the same name; a key set to `"fastgate.settings"` reads its
//! value from the file's `[settings]`. The file becomes a config layer of its own, so its bytes key
//! every pass and must be committed like `fastgate.toml`.
//!
//! fastgate refuses to start when the two disagree: a list set in both, a section or setting the
//! TOML does not point at, a pointer with nothing to read, a file whose boundary does not exist, or
//! anything else in the folder. A value that fastgate cannot place is never dropped silently.

mod build;
mod folder;
mod parse;
mod pattern;
#[cfg(test)]
mod tests;
pub mod write;

use super::LayerKind;
use super::layers::Found;
use crate::config::tree::source::Source;
use crate::config::tree::{Node, Value, join_key};
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) use folder::apply;
pub use parse::LISTS;

/// The word that points a list key at its section of the settings file.
pub const FILE_WORD: &str = "fastgate.file";
/// The word that points a setting at the file's `[settings]`.
pub const SETTINGS_WORD: &str = "fastgate.settings";
/// The folder of the boundaries' settings files, from the project root.
pub const FOLDER: &str = ".fastgate/boundaries";
/// The file's name inside a boundary's folder.
pub const FILE_NAME: &str = "settings";

/// The text that opens a new settings file, which says how its paths count.
pub const HEADER: &str = "\
# Settings of one boundary, read where its key in fastgate.toml says \"fastgate.file\" or
# \"fastgate.settings\". Every path counts from the project root, the folder that holds
# fastgate.toml and .fastgate/, not from this file's folder.
# [paths], [ignore] and [include] take one pattern per line, as in .gitignore: `#` starts a
# comment, a trailing `/` names a folder and everything below it, a name with no `/` matches at
# any depth, and `!` takes back what the lines before it matched. [settings] takes `key = value`.
";

/// One key of `[boundary.<name>]` that points into the settings file.
#[derive(Debug, Clone)]
struct Pointer {
    word: &'static str,
    source: Source,
}

/// What `fastgate.toml` and its includes say about one boundary: each key's pointer, and the keys
/// they set to a value of their own.
#[derive(Debug, Default)]
struct Declared {
    pointers: BTreeMap<String, Pointer>,
    values: BTreeMap<String, Source>,
}

/// The word each key takes: a list's word for `paths`, `ignore` and `include`, else the
/// settings word.
fn word_for(key: &str) -> &'static str {
    if parse::LISTS.contains(&key) {
        FILE_WORD
    } else {
        SETTINGS_WORD
    }
}

/// A refusal of a settings file or a pointer to it, naming the skill page with the fix.
fn refusal(code: &'static fastgate_diag::Code, why: String) -> Diagnostic {
    Diagnostic::error(code, format!("{why} (see {})", codes::SKILL_PAGE))
}

/// The refusal placed at a key of the TOML.
fn at_key(source: &Source, key: &str, why: String) -> Diagnostic {
    source.place(refusal(&codes::config::BOUNDARY_SETTINGS, why), key)
}

/// The refusal placed at a line of the settings file.
fn at_line(file: &Path, line: u32, code: &'static fastgate_diag::Code, why: String) -> Diagnostic {
    let source = Source::File {
        file: file.to_path_buf(),
        line,
        column: 1,
    };
    source.place(refusal(code, why), "")
}

/// Every pointer and value set under `[boundary.<name>]` in the project's own files, and each
/// pointer in a place that has no settings file to read, refused and taken out.
fn declared(layers: &mut [super::Layer], found: &mut Found) -> BTreeMap<String, Declared> {
    let mut all: BTreeMap<String, Declared> = BTreeMap::new();
    for layer in layers.iter_mut() {
        let own = matches!(layer.kind, LayerKind::Project | LayerKind::Include);
        refuse_global_pointers(&mut layer.tree, found);
        let Some(table) = layer.tree.at(&["boundary"]).and_then(Node::table) else {
            continue;
        };
        let mut taken = Vec::new();
        for (name, entry) in &table.entries {
            let declared = all.entry(name.clone()).or_default();
            for (key, value) in entry.node.table().map(|t| &t.entries).into_iter().flatten() {
                let Some(word) = pointer_word(&value.node) else {
                    let source = value.node.source.clone();
                    declared.values.insert(key.clone(), source);
                    continue;
                };
                taken.push((name.clone(), key.clone()));
                let at = join_key(&join_key("boundary", name), key);
                let source = value.node.source.clone();
                match misplaced(own, key, word, &at) {
                    Some(why) => found.faults.push(at_key(&source, &at, why)),
                    None => {
                        let pointer = Pointer { word, source };
                        declared.pointers.insert(key.clone(), pointer);
                    }
                }
            }
        }
        for (name, key) in taken {
            layer.tree.take(&["boundary", &name, &key]);
        }
    }
    all
}

/// The word a value is, when it is one of the two that point at the settings file.
fn pointer_word(node: &Node) -> Option<&'static str> {
    match &node.value {
        Value::String(text) if text == FILE_WORD => Some(FILE_WORD),
        Value::String(text) if text == SETTINGS_WORD => Some(SETTINGS_WORD),
        _ => None,
    }
}

/// Why a pointer cannot be followed: it stands in a file other than fastgate.toml and its
/// includes, or it is the other key kind's word.
fn misplaced(own: bool, key: &str, word: &str, at: &str) -> Option<String> {
    if !own {
        return Some(format!(
            "`{at}` points at the settings file, which only fastgate.toml and its includes may do; set the value itself here"
        ));
    }
    let right = word_for(key);
    (word != right).then(|| format!("`{key}` takes `\"{right}\"`, not `\"{word}\"`"))
}

/// `[boundaries]` has no settings file, so a pointer there can never be read.
fn refuse_global_pointers(tree: &mut Node, found: &mut Found) {
    let Some(table) = tree.at(&["boundaries"]).and_then(Node::table) else {
        return;
    };
    let pointed: Vec<(String, Source)> = table
        .entries
        .iter()
        .filter(|(_, e)| pointer_word(&e.node).is_some())
        .map(|(key, e)| (key.clone(), e.node.source.clone()))
        .collect();
    for (key, source) in pointed {
        let at = join_key("boundaries", &key);
        let why = format!(
            "`{at}` cannot point at a settings file: `[boundaries]` has none; set the value here, or point each `[boundary.<name>]` at its own file"
        );
        found.faults.push(at_key(&source, &at, why));
        tree.take(&["boundaries", &key]);
    }
}
