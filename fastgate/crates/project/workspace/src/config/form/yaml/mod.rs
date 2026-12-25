//! A YAML file to be written: settings in their order, with the comments that go with them, and
//! laid out the way the samples of the skill look.
//!
//! ```
//! # use fastgate_workspace::config::form::yaml::{Map, document};
//! let mut api = Map::open();
//! api.put("paths", vec!["services/api/**".to_owned()]);
//! api.put("language", "rust");
//! let text = document(&["The API server".to_owned()], &api);
//! assert_eq!(text, "# The API server\n\npaths: [services/api/**]\nlanguage: rust\n");
//! ```

mod quote;
mod write;

pub use write::document;

/// One value, in the order in which it is written.
#[derive(Debug, Clone, PartialEq)]
pub enum Yaml {
    Bool(bool),
    Number(i64),
    Text(String),
    /// The words of one command, always on one line.
    Words(Vec<String>),
    List(Vec<String>),
    Map(Map),
}

/// One setting.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub key: String,
    pub value: Yaml,
    /// What stands behind it, without the `#`.
    pub comment: Option<String>,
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

    /// Adds the setting `key`, which the map does not have yet.
    pub fn put(&mut self, key: &str, value: impl Into<Yaml>) {
        self.add(key, value.into(), None);
    }

    /// The same, with a comment behind it.
    pub fn put_with(&mut self, key: &str, value: impl Into<Yaml>, comment: &str) {
        self.add(key, value.into(), Some(comment.to_owned()));
    }

    /// Adds `key` with a list or a map, unless it is empty.
    pub fn put_full(&mut self, key: &str, value: impl Into<Yaml>) {
        let value = value.into();
        if !value.is_empty() {
            self.put(key, value);
        }
    }

    fn add(&mut self, key: &str, value: Yaml, comment: Option<String>) {
        self.fields.push(Field {
            key: key.to_owned(),
            value,
            comment,
        });
    }
}

impl Yaml {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Words(items) | Self::List(items) => items.is_empty(),
            Self::Map(map) => map.is_empty(),
            Self::Bool(_) | Self::Number(_) | Self::Text(_) => false,
        }
    }
}

impl From<bool> for Yaml {
    fn from(on: bool) -> Self {
        Self::Bool(on)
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

impl From<Map> for Yaml {
    fn from(map: Map) -> Self {
        Self::Map(map)
    }
}

impl From<Vec<String>> for Yaml {
    fn from(texts: Vec<String>) -> Self {
        Self::List(texts)
    }
}
