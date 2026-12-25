//! The new files while they are written, with everything that a converter needs at hand: the old
//! config, its comments and the list of what could not be carried over.

use super::comments::Comments;
use super::note::{Note, NoteKind};
use super::old::Old;
use crate::config::de::Sourced;
use crate::config::form::yaml::Comment;
use crate::config::form::yaml::{Item, Map, Yaml, document};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use std::collections::BTreeMap;

/// One new file, before it is text.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Page {
    pub header: Vec<String>,
    pub body: Yaml,
}

impl Page {
    pub(crate) fn text(&self) -> String {
        document(&self.header, &self.body)
    }
}

pub(super) struct Draft<'a> {
    pub old: &'a Old,
    pub comments: Comments,
    pub notes: Vec<Note>,
    /// The new files by their path in the project, with `/` between folders.
    pub pages: BTreeMap<String, Page>,
    /// Files that are no config, such as scripts and `.fastignore`, with their whole text.
    pub plain: BTreeMap<String, String>,
    /// What became of each old target, by its new names.
    pub names: BTreeMap<String, Vec<String>>,
}

impl<'a> Draft<'a> {
    pub(crate) fn new(old: &'a Old) -> Self {
        Self {
            old,
            comments: old.comments(),
            notes: Vec::new(),
            pages: BTreeMap::new(),
            plain: BTreeMap::new(),
            names: BTreeMap::new(),
        }
    }

    pub(crate) fn page(
        &mut self,
        path: impl Into<String>,
        header: Vec<String>,
        body: impl Into<Yaml>,
    ) {
        let body = body.into();
        if !body.is_empty() {
            self.pages.insert(path.into(), Page { header, body });
        }
    }

    /// Names an old setting by its place.
    pub(crate) fn note(&mut self, kind: NoteKind, source: &Source, text: impl Into<String>) {
        let (file, line) = match source {
            Source::File { file, line, .. } => (Some(file.clone()), Some(*line)),
            _ => (None, None),
        };
        let note = Note {
            kind,
            file,
            line,
            old: self.old.line(source),
            text: text.into(),
        };
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// Names the old setting at `path`, when a file set it.
    pub(crate) fn note_at(&mut self, kind: NoteKind, path: &[&str], text: impl Into<String>) {
        if let Some(source) = self.entry(path).map(|entry| entry.key_source.clone()) {
            self.note(kind, &source, text);
        }
    }

    pub(crate) fn entry(&self, path: &[&str]) -> Option<&'a Entry> {
        self.old.tree.entry(path)
    }

    /// The comments above and beside the old setting at `path`.
    pub(crate) fn comment(&mut self, path: &[&str]) -> Comment {
        let Some(entry) = self.entry(path) else {
            return Comment::default();
        };
        self.comment_of(entry)
    }

    fn comment_of(&mut self, entry: &Entry) -> Comment {
        let mut comment = self.comments.take(&entry.key_source);
        comment.join(self.comments.take(&entry.node.source));
        comment
    }

    /// `key` with `value`, and the comments of the old setting at `path`. An empty list or map is
    /// left out.
    pub(crate) fn put(&mut self, map: &mut Map, key: &str, value: impl Into<Yaml>, path: &[&str]) {
        let value = value.into();
        if !value.is_empty() {
            self.put_any(map, key, value, path);
        }
    }

    /// The same, where an empty list says something too.
    pub(crate) fn put_any(&mut self, map: &mut Map, key: &str, value: Yaml, path: &[&str]) {
        let comment = self.comment(path);
        map.put_with(key, value, comment);
    }

    /// `key` with the old value at `path` as it is, when a file set it.
    pub(crate) fn copy(&mut self, map: &mut Map, key: &str, path: &[&str]) {
        if let Some(entry) = self.entry(path) {
            let comment = self.comment_of(entry);
            let value = self.value(&entry.node);
            if !value.is_empty() {
                map.put_with(key, value, comment);
            }
        }
    }

    /// A list of words, each with the comment of its own line.
    pub(crate) fn list(&mut self, texts: &[Sourced<String>]) -> Yaml {
        self.list_as(texts, Clone::clone)
    }

    pub(crate) fn list_as(
        &mut self,
        texts: &[Sourced<String>],
        new: impl Fn(&String) -> String,
    ) -> Yaml {
        let items = texts.iter().map(|text| Item {
            value: Yaml::Text(new(&text.value)),
            comment: self.comments.take(&text.source),
        });
        Yaml::List(items.collect())
    }

    /// An old value as it stands, its settings in the order of the file.
    pub(crate) fn value(&mut self, node: &Node) -> Yaml {
        match &node.value {
            Value::Table(table) => {
                let mut entries: Vec<_> = table.entries.iter().collect();
                entries.sort_by_key(|(_, entry)| line(&entry.key_source));
                let mut map = Map::default();
                for (key, entry) in entries {
                    let comment = self.comment_of(entry);
                    let value = self.value(&entry.node);
                    map.put_with(key, value, comment);
                }
                Yaml::Map(map)
            }
            Value::Array(items) => {
                let items = items.iter().map(|item| Item {
                    comment: self.comments.take(&item.source),
                    value: self.value(item),
                });
                Yaml::List(items.collect())
            }
            _ => plain(node.to_json()),
        }
    }
}

fn plain(value: serde_json::Value) -> Yaml {
    match value {
        serde_json::Value::Bool(on) => Yaml::Bool(on),
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(whole) => Yaml::Number(whole),
            None => Yaml::Text(number.to_string()),
        },
        serde_json::Value::String(text) => Yaml::Text(text),
        other => Yaml::Text(other.to_string()),
    }
}

/// The place of a setting among the others of its table.
fn line(source: &Source) -> (std::path::PathBuf, u32, u32) {
    match source {
        Source::File { file, line, column } => (file.clone(), *line, *column),
        _ => (std::path::PathBuf::new(), 0, 0),
    }
}
