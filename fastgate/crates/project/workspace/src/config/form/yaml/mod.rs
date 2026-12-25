//! A YAML file to be written: settings in their order, with the comments that go with them, and
//! laid out the way the samples of the skill look.
//!
//! ```
//! # use fastgate_workspace::config::form::yaml::{Map, document};
//! let mut api = Map::open();
//! api.put("paths", vec!["services/api/**".to_owned()]);
//! api.put("language", "rust");
//! let text = document(&["The API server".to_owned()], &api.into());
//! assert_eq!(text, "# The API server\n\npaths: [services/api/**]\nlanguage: rust\n");
//! ```

mod comment;
mod quote;
mod write;

use crate::config::de::Sourced;
pub use comment::Comment;
pub use write::document;

/// One value, in the order in which it is written.
#[derive(Debug, Clone, PartialEq)]
pub enum Yaml {
    Bool(bool),
    Number(i64),
    Text(String),
    /// The words of one command, always on one line.
    Words(Vec<String>),
    List(Vec<Item>),
    Map(Map),
}

/// One entry of a list.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub value: Yaml,
    pub comment: Comment,
}

/// One setting.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub key: String,
    pub value: Yaml,
    pub comment: Comment,
}

/// How a map is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    /// On one line when it fits.
    #[default]
    Short,
    /// One line for each setting.
    Lines,
    /// One line for each setting, with an empty line around the map.
    Open,
}

/// Settings in their order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Map {
    pub fields: Vec<Field>,
    pub shape: Shape,
}

impl Map {
    /// Settings with a line for each one.
    pub fn lines() -> Self {
        Self {
            shape: Shape::Lines,
            ..Self::default()
        }
    }

    /// The same, with an empty line around it: a file, a boundary's group, a service.
    pub fn open() -> Self {
        Self {
            shape: Shape::Open,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&Yaml> {
        let field = self.fields.iter().find(|field| field.key == key)?;
        Some(&field.value)
    }

    pub fn map_mut(&mut self, key: &str) -> Option<&mut Self> {
        let field = self.fields.iter_mut().find(|field| field.key == key)?;
        match &mut field.value {
            Yaml::Map(map) => Some(map),
            _ => None,
        }
    }

    pub fn take(&mut self, key: &str) -> Option<Field> {
        let at = self.fields.iter().position(|field| field.key == key)?;
        Some(self.fields.remove(at))
    }

    /// Sets `key`. A second call for the same key replaces the first one in its place.
    pub fn put(&mut self, key: &str, value: impl Into<Yaml>) {
        self.put_with(key, value, Comment::default());
    }

    /// Sets `key`, in its old place when it is there already. The comments of both stay.
    pub fn put_with(&mut self, key: &str, value: impl Into<Yaml>, comment: Comment) {
        let value = value.into();
        match self.fields.iter_mut().find(|field| field.key == key) {
            Some(field) => {
                field.value = value;
                field.comment.join(comment);
            }
            None => self.fields.push(Field {
                key: key.to_owned(),
                value,
                comment,
            }),
        }
    }

    /// Sets `key` to a list or a map, unless it is empty.
    pub fn put_full(&mut self, key: &str, value: impl Into<Yaml>) {
        let value = value.into();
        if !value.is_empty() {
            self.put(key, value);
        }
    }

    /// Puts the settings in the order of `keys`; any other setting stays behind them.
    pub fn sort(&mut self, keys: &[&str]) {
        let place = |field: &Field| keys.iter().position(|key| *key == field.key);
        self.fields
            .sort_by_key(|field| place(field).unwrap_or(usize::MAX));
    }
}

impl Yaml {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Words(words) => words.is_empty(),
            Self::List(items) => items.is_empty(),
            Self::Map(map) => map.is_empty(),
            Self::Bool(_) | Self::Number(_) | Self::Text(_) => false,
        }
    }

    /// The plain value, without its layout and comments, to compare it with another.
    pub fn plain(&self) -> serde_json::Value {
        match self {
            Self::Bool(on) => (*on).into(),
            Self::Number(number) => (*number).into(),
            Self::Text(text) => text.as_str().into(),
            Self::Words(words) => words.as_slice().into(),
            Self::List(items) => items.iter().map(|item| item.value.plain()).collect(),
            Self::Map(map) => map
                .fields
                .iter()
                .map(|field| (field.key.clone(), field.value.plain()))
                .collect(),
        }
    }

    pub fn same(&self, other: &Self) -> bool {
        self.plain() == other.plain()
    }
}

impl From<Yaml> for Item {
    fn from(value: Yaml) -> Self {
        Self {
            value,
            comment: Comment::default(),
        }
    }
}

impl From<bool> for Yaml {
    fn from(on: bool) -> Self {
        Self::Bool(on)
    }
}

impl From<u32> for Yaml {
    fn from(number: u32) -> Self {
        Self::Number(number.into())
    }
}

impl From<&str> for Yaml {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<String> for Yaml {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&Sourced<String>> for Yaml {
    fn from(text: &Sourced<String>) -> Self {
        Self::Text(text.value.clone())
    }
}

impl From<Map> for Yaml {
    fn from(map: Map) -> Self {
        Self::Map(map)
    }
}

impl From<Vec<Item>> for Yaml {
    fn from(items: Vec<Item>) -> Self {
        Self::List(items)
    }
}

impl From<Vec<String>> for Yaml {
    fn from(texts: Vec<String>) -> Self {
        Self::List(
            texts
                .into_iter()
                .map(|text| Self::Text(text).into())
                .collect(),
        )
    }
}

impl From<Vec<Yaml>> for Yaml {
    fn from(values: Vec<Yaml>) -> Self {
        Self::List(values.into_iter().map(Item::from).collect())
    }
}

/// `run`: one command stands alone, several stand in a list.
pub fn commands(mut lines: Vec<Yaml>) -> Yaml {
    if lines.len() == 1 && matches!(lines[0], Yaml::Words(_)) {
        return lines.remove(0);
    }
    lines.into()
}
