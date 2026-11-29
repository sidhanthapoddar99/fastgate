//! Reads typed structs out of a [`Node`] tree with serde, so every error carries the source and the
//! dotted key of the value that caused it.
//!
//! Two things go beyond a plain serde deserializer:
//! - An unknown key in a struct is recorded in the [`Sink`] and skipped, so one pass reports every
//!   unknown key instead of stopping at the first.
//! - [`Sourced`] receives the source and key of its value, which is how the model's patterns,
//!   rules and targets know where they were written.

use crate::source::Source;
use crate::tree::{Node, Value, join_index, join_key};
use fast_gate_diag::{Diagnostic, codes};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, Unexpected,
    Visitor,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt;

/// A value with the place it was written and its dotted key.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sourced<T> {
    pub value: T,
    pub source: Source,
    pub key: String,
}

impl<T> Sourced<T> {
    /// A value no file set, such as a built-in default.
    pub fn default_value(value: T) -> Self {
        Self {
            value,
            source: Source::Default,
            key: String::new(),
        }
    }
}

impl<T> Sourced<T> {
    /// An error about this value: the cause names its key, and the location is its place.
    pub fn diagnostic(
        &self,
        code: &'static fast_gate_diag::Code,
        cause: impl fmt::Display,
    ) -> Diagnostic {
        let diag = Diagnostic::error(code, format!("`{}`: {cause}", self.key));
        match self.source.location(&self.key) {
            Some(loc) => diag.at(loc),
            None => diag,
        }
    }
}

/// The struct name [`NodeDe`] recognises to hand over a source. No real struct has it.
const SOURCED: &str = "$fast_gate_config::Sourced";
const SOURCED_FIELDS: &[&str] = &["value", "key", "source"];

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Sourced<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_struct(
            SOURCED,
            SOURCED_FIELDS,
            SourcedVisitor(std::marker::PhantomData),
        )
    }
}

struct SourcedVisitor<T>(std::marker::PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for SourcedVisitor<T> {
    type Value = Sourced<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let (mut value, mut key, mut source) = (None, String::new(), Source::Default);
        while let Some(name) = map.next_key::<String>()? {
            match name.as_str() {
                "value" => value = Some(map.next_value()?),
                "key" => key = map.next_value()?,
                "source" => source = map.next_value()?,
                other => return Err(de::Error::unknown_field(other, SOURCED_FIELDS)),
            }
        }
        let value = value.ok_or_else(|| de::Error::missing_field("value"))?;
        Ok(Sourced { value, source, key })
    }
}

/// A sourced value serialises as the bare value, so defaults in the JSON Schema read plainly.
impl<T: Serialize> Serialize for Sourced<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(s)
    }
}

impl<T: JsonSchema> JsonSchema for Sourced<T> {
    fn inline_schema() -> bool {
        T::inline_schema()
    }
    fn schema_name() -> Cow<'static, str> {
        T::schema_name()
    }
    fn schema_id() -> Cow<'static, str> {
        T::schema_id()
    }
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        T::json_schema(generator)
    }
}

/// What went wrong with one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    UnknownKey { allowed: Vec<String> },
    WrongType,
    MissingKey,
    BadValue,
    Other,
}

/// One error, located at the value that caused it.
#[derive(Debug, Clone, PartialEq)]
pub struct DeError {
    pub kind: Kind,
    pub message: String,
    pub source: Option<Source>,
    pub key: String,
    /// For a missing key, the field name; the key is the table's until the error is located.
    missing: Option<String>,
}

impl DeError {
    fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            source: None,
            key: String::new(),
            missing: None,
        }
    }

    /// Fills in the place, unless an inner value already did.
    fn locate(mut self, source: &Source, key: &str) -> Self {
        if self.source.is_none() {
            self.source = Some(source.clone());
            self.key = match self.missing.take() {
                Some(field) => join_key(key, &field),
                None => key.to_owned(),
            };
        }
        self
    }

    /// The diagnostic for this error.
    pub fn to_diagnostic(&self) -> Diagnostic {
        let code = match self.kind {
            Kind::UnknownKey { .. } => &codes::config::UNKNOWN_KEY,
            Kind::WrongType => &codes::config::WRONG_TYPE,
            Kind::MissingKey => &codes::config::MISSING_KEY,
            Kind::BadValue | Kind::Other => &codes::config::BAD_VALUE,
        };
        let subject = if self.key.is_empty() {
            "the file".to_owned()
        } else {
            format!("`{}`", self.key)
        };
        let mut cause = match &self.kind {
            Kind::UnknownKey { .. } => format!("unknown key {subject}"),
            Kind::MissingKey => format!("{subject} is required"),
            _ => format!("{subject}: {}", self.message),
        };
        let source = self.source.clone().unwrap_or_default();
        if source.file().is_none() && source != Source::Default {
            cause.push_str(&format!(" (from {source})"));
        }
        let mut diag = Diagnostic::error(code, cause);
        if let Some(loc) = source.location(&self.key) {
            diag = diag.at(loc);
        }
        if let Kind::UnknownKey { allowed } = &self.kind {
            let field = self.key.rsplit('.').next().unwrap_or(&self.key);
            if let Some(near) = closest(field, allowed) {
                diag = diag.note(format!("did you mean `{near}`?"));
            }
            diag = diag.note(format!("allowed here: {}", allowed.join(", ")));
        }
        diag
    }
}

impl fmt::Display for DeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DeError {}

/// serde's words for TOML's: a sequence is an array, a map or a struct is a table.
fn toml_words(text: String) -> String {
    let mut text = text
        .replace("a sequence", "an array")
        .replace("sequence", "an array")
        .replace("a map", "a table")
        .replace("map", "a table");
    while let Some(i) = text.find("struct ") {
        let rest = &text[i + "struct ".len()..];
        let name_len = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        text = format!("{}a table{}", &text[..i], &rest[name_len..]);
    }
    text
}

impl de::Error for DeError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::new(Kind::Other, msg.to_string())
    }

    fn invalid_type(unexp: Unexpected<'_>, exp: &dyn de::Expected) -> Self {
        Self::new(
            Kind::WrongType,
            toml_words(format!("expected {exp}, found {unexp}")),
        )
    }

    fn invalid_value(unexp: Unexpected<'_>, exp: &dyn de::Expected) -> Self {
        Self::new(
            Kind::BadValue,
            toml_words(format!("expected {exp}, found {unexp}")),
        )
    }

    fn invalid_length(len: usize, exp: &dyn de::Expected) -> Self {
        Self::new(
            Kind::BadValue,
            toml_words(format!("expected {exp}, found {len} entries")),
        )
    }

    fn unknown_variant(variant: &str, expected: &'static [&'static str]) -> Self {
        Self::new(
            Kind::BadValue,
            format!(
                "`{variant}` is not allowed; use one of {}",
                quoted(expected)
            ),
        )
    }

    fn unknown_field(field: &str, expected: &'static [&'static str]) -> Self {
        Self::new(
            Kind::UnknownKey {
                allowed: expected.iter().map(|s| (*s).to_owned()).collect(),
            },
            format!("unknown key `{field}`"),
        )
    }

    fn missing_field(field: &'static str) -> Self {
        let mut e = Self::new(Kind::MissingKey, format!("`{field}` is required"));
        e.missing = Some(field.to_owned());
        e
    }
}

fn quoted(names: &[&str]) -> String {
    names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The allowed name closest to a misspelt one, when it is close enough to be a typo.
fn closest<'a>(name: &str, allowed: &'a [String]) -> Option<&'a str> {
    allowed
        .iter()
        .map(|a| (edit_distance(name, a), a))
        .filter(|(d, a)| *d <= (a.len() / 3).max(1))
        .min_by_key(|(d, _)| *d)
        .map(|(_, a)| a.as_str())
}

/// Edit distance where swapping two neighbouring letters counts as one edit, as in `lits` for `list`.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[a.len()][b.len()]
}

/// Errors recorded while reading, in the order they were found.
#[derive(Debug, Default)]
pub struct Sink {
    errors: RefCell<Vec<DeError>>,
}

impl Sink {
    pub fn push(&self, e: DeError) {
        self.errors.borrow_mut().push(e);
    }

    pub fn into_diagnostics(self) -> Vec<Diagnostic> {
        self.errors
            .into_inner()
            .iter()
            .map(DeError::to_diagnostic)
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.errors.borrow().is_empty()
    }
}

/// Reads a `T` from a node. On failure the error goes into the sink and the result is `None`.
pub fn read<T: DeserializeOwned>(node: &Node, key: &str, sink: &Sink) -> Option<T> {
    let de = NodeDe {
        node,
        key: key.to_owned(),
        sink,
    };
    match T::deserialize(de) {
        Ok(v) => Some(v),
        Err(e) => {
            sink.push(e.locate(&node.source, key));
            None
        }
    }
}

/// Records an unknown key at the place the key was written.
pub fn unknown_key(sink: &Sink, key_source: &Source, key: String, allowed: &[&str]) {
    let mut e = DeError::new(
        Kind::UnknownKey {
            allowed: allowed.iter().map(|s| (*s).to_owned()).collect(),
        },
        format!("unknown key `{key}`"),
    );
    e.source = Some(key_source.clone());
    e.key = key;
    sink.push(e);
}

struct NodeDe<'a> {
    node: &'a Node,
    key: String,
    sink: &'a Sink,
}

impl NodeDe<'_> {
    fn locate(&self, e: DeError) -> DeError {
        e.locate(&self.node.source, &self.key)
    }

    fn type_error(&self, exp: &dyn de::Expected) -> DeError {
        let unexp = match &self.node.value {
            Value::String(s) => Unexpected::Str(s),
            Value::Integer(i) => Unexpected::Signed(*i),
            Value::Float(f) => Unexpected::Float(*f),
            Value::Bool(b) => Unexpected::Bool(*b),
            Value::Datetime(_) => Unexpected::Other("a date"),
            Value::Array(_) => Unexpected::Seq,
            Value::Table(_) => Unexpected::Map,
        };
        self.locate(de::Error::invalid_type(unexp, exp))
    }
}

impl<'de> Deserializer<'de> for NodeDe<'_> {
    type Error = DeError;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, DeError> {
        let result = match &self.node.value {
            Value::String(s) => v.visit_str(s),
            Value::Integer(i) => v.visit_i64(*i),
            Value::Float(f) => v.visit_f64(*f),
            Value::Bool(b) => v.visit_bool(*b),
            Value::Datetime(_) => return Err(self.type_error(&v)),
            Value::Array(items) => v.visit_seq(Seq {
                items: items.iter().enumerate(),
                key: &self.key,
                sink: self.sink,
            }),
            Value::Table(t) => v.visit_map(Map {
                entries: t.entries.iter(),
                fields: None,
                pending: None,
                key: &self.key,
                sink: self.sink,
            }),
        };
        result.map_err(|e| self.locate(e))
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, DeError> {
        v.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        v: V,
    ) -> Result<V::Value, DeError> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, DeError> {
        if name == SOURCED {
            let source = serde_json::to_value(&self.node.source)
                .map_err(|e| self.locate(de::Error::custom(e)))?;
            return v
                .visit_map(SourcedMap {
                    de: Some(NodeDe {
                        node: self.node,
                        key: self.key.clone(),
                        sink: self.sink,
                    }),
                    key: Some(self.key.clone()),
                    source: Some(source),
                    step: 0,
                })
                .map_err(|e| self.locate(e));
        }
        let Value::Table(t) = &self.node.value else {
            return Err(self.type_error(&v));
        };
        v.visit_map(Map {
            entries: t.entries.iter(),
            fields: Some(fields),
            pending: None,
            key: &self.key,
            sink: self.sink,
        })
        .map_err(|e| self.locate(e))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, DeError> {
        match &self.node.value {
            Value::String(s) => v
                .visit_enum(s.as_str().into_deserializer())
                .map_err(|e| self.locate(e)),
            _ => Err(self.type_error(&v)),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map identifier ignored_any
    }
}

struct Seq<'a, I> {
    items: I,
    key: &'a str,
    sink: &'a Sink,
}

impl<'de, 'a, I: Iterator<Item = (usize, &'a Node)>> SeqAccess<'de> for Seq<'a, I> {
    type Error = DeError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, DeError> {
        let Some((i, node)) = self.items.next() else {
            return Ok(None);
        };
        seed.deserialize(NodeDe {
            node,
            key: join_index(self.key, i),
            sink: self.sink,
        })
        .map(Some)
    }
}

struct Map<'a, I> {
    entries: I,
    /// The struct's fields. A key outside them is recorded and skipped.
    fields: Option<&'static [&'static str]>,
    pending: Option<(&'a str, &'a Node)>,
    key: &'a str,
    sink: &'a Sink,
}

impl<'de, 'a, I: Iterator<Item = (&'a String, &'a crate::tree::Entry)>> MapAccess<'de>
    for Map<'a, I>
{
    type Error = DeError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, DeError> {
        for (name, entry) in self.entries.by_ref() {
            if let Some(fields) = self.fields
                && !fields.contains(&name.as_str())
            {
                unknown_key(
                    self.sink,
                    &entry.key_source,
                    join_key(self.key, name),
                    fields,
                );
                continue;
            }
            self.pending = Some((name, &entry.node));
            let key: de::value::StrDeserializer<'_, DeError> = name.as_str().into_deserializer();
            return seed
                .deserialize(key)
                .map(Some)
                .map_err(|e| e.locate(&entry.key_source, &join_key(self.key, name)));
        }
        Ok(None)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, DeError> {
        let (name, node) = self
            .pending
            .take()
            .ok_or_else(|| DeError::new(Kind::Other, "a value was read before its key"))?;
        seed.deserialize(NodeDe {
            node,
            key: join_key(self.key, name),
            sink: self.sink,
        })
    }
}

/// The three entries a [`Sourced`] reads: the value, its key and its source.
struct SourcedMap<'a> {
    de: Option<NodeDe<'a>>,
    key: Option<String>,
    source: Option<serde_json::Value>,
    step: usize,
}

impl<'de> MapAccess<'de> for SourcedMap<'_> {
    type Error = DeError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, DeError> {
        let Some(name) = SOURCED_FIELDS.get(self.step) else {
            return Ok(None);
        };
        let key: de::value::StrDeserializer<'_, DeError> = name.into_deserializer();
        seed.deserialize(key).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, DeError> {
        let step = self.step;
        self.step += 1;
        let missing = || DeError::new(Kind::Other, "a sourced value was read twice");
        match step {
            0 => seed.deserialize(self.de.take().ok_or_else(missing)?),
            1 => {
                let key: de::value::StringDeserializer<DeError> =
                    self.key.take().ok_or_else(missing)?.into_deserializer();
                seed.deserialize(key)
            }
            _ => seed
                .deserialize(self.source.take().ok_or_else(missing)?)
                .map_err(de::Error::custom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::toml_doc;
    use std::path::Path;

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "kebab-case")]
    struct Thing {
        name: Sourced<String>,
        #[serde(default)]
        list: Vec<Sourced<String>>,
        #[allow(dead_code)]
        count: Option<u32>,
    }

    fn doc(text: &str) -> Node {
        toml_doc::parse(text, Path::new("t.toml")).expect("parses")
    }

    #[test]
    fn sourced_values_know_their_place_and_key() {
        let node = doc("[t]\nname = \"a\"\nlist = [\"x\", \"y\"]\n");
        let sink = Sink::default();
        let t: Thing = read(node.at(&["t"]).expect("t"), "t", &sink).expect("reads");
        assert!(sink.is_empty());
        assert_eq!(t.name.value, "a");
        assert_eq!(t.name.key, "t.name");
        assert_eq!(t.name.source.to_string(), "t.toml:2:8");
        assert_eq!(t.list[1].key, "t.list[1]");
        assert_eq!(t.list[1].source.to_string(), "t.toml:3:14");
    }

    #[test]
    fn every_unknown_key_is_reported_and_the_rest_still_reads() {
        let node = doc("name = \"a\"\nnaem = 1\nlits = []\n");
        let sink = Sink::default();
        let t: Option<Thing> = read(&node, "", &sink);
        assert!(t.is_some());
        let diags = sink.into_diagnostics();
        assert_eq!(diags.len(), 2);
        assert!(diags.iter().all(|d| d.code.id == "FG2010"));
        assert_eq!(diags[0].cause, "unknown key `lits`");
        assert!(diags[0].notes.iter().any(|n| n == "did you mean `list`?"));
        let loc = diags[1].location.as_ref().expect("located");
        assert_eq!((loc.line, loc.key.as_deref()), (Some(2), Some("naem")));
    }

    #[test]
    fn a_wrong_type_points_at_the_value() {
        let node = doc("name = \"a\"\nlist = [\"x\", 3]\n");
        let sink = Sink::default();
        assert!(read::<Thing>(&node, "", &sink).is_none());
        let d = &sink.into_diagnostics()[0];
        assert_eq!(d.code.id, "FG2011");
        assert_eq!(d.cause, "`list[1]`: expected a string, found integer `3`");
        assert_eq!(d.location.as_ref().and_then(|l| l.column), Some(14));
    }

    #[test]
    fn a_missing_key_points_at_its_table() {
        let node = doc("[t]\nlist = []\n");
        let sink = Sink::default();
        assert!(read::<Thing>(node.at(&["t"]).expect("t"), "t", &sink).is_none());
        let d = &sink.into_diagnostics()[0];
        assert_eq!(d.code.id, "FG2012");
        assert_eq!(d.cause, "`t.name` is required");
        // A table's place is its header.
        assert_eq!(d.location.as_ref().and_then(|l| l.line), Some(1));
    }

    #[test]
    fn serde_words_become_toml_words() {
        assert_eq!(
            toml_words("expected struct RuleDef, found a sequence".into()),
            "expected a table, found an array"
        );
        assert_eq!(edit_distance("ownz", "owns"), 1);
        assert_eq!(edit_distance("lits", "list"), 1);
    }
}
