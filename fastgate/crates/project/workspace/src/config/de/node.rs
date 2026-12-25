//! The serde deserializer over a [`Node`] tree. It locates every error at the value that caused
//! it, skips and records unknown struct keys, and hands [`super::Sourced`] its source.

use super::error::{DeError, Kind};
use super::shape::{SHAPE, Shaped, shape_of};
use super::sourced::{DATE, SOURCED, SOURCED_FIELDS, hand_over};
use super::{Sink, unknown_key};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value, join_index, join_key};
use serde::Deserializer;
use serde::de::{
    self, DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, Unexpected, Visitor,
};

pub(super) struct NodeDe<'a> {
    pub(super) node: &'a Node,
    pub(super) key: String,
    pub(super) sink: &'a Sink,
}

impl<'a> NodeDe<'a> {
    /// A value that stood under another key in its file keeps that key, which is the one that its
    /// author can find.
    pub(super) fn new(node: &'a Node, key: String, sink: &'a Sink) -> Self {
        let written = node.original_key.as_ref().filter(|_| sink.written);
        Self {
            node,
            key: written.cloned().unwrap_or(key),
            sink,
        }
    }

    fn locate(&self, e: DeError) -> DeError {
        e.locate(&self.node.source, &self.key)
    }

    pub(super) fn type_error(&self, exp: &dyn de::Expected) -> DeError {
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

    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, DeError> {
        match &self.node.written {
            Some(text) => v.visit_str(text).map_err(|e| self.locate(e)),
            None => self.deserialize_any(v),
        }
    }

    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, DeError> {
        self.deserialize_str(v)
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, DeError> {
        v.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        v: V,
    ) -> Result<V::Value, DeError> {
        // TOML has a form of its own for a date, and JSON and TOML can both write one as text.
        if name == DATE
            && let Value::Datetime(text) | Value::String(text) = &self.node.value
        {
            return v.visit_str(text).map_err(|e| self.locate(e));
        }
        v.visit_newtype_struct(self)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, DeError> {
        if name == SOURCED {
            let source = self.node.source.clone();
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
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, DeError> {
        if name == SHAPE {
            return match shape_of(self.node, variants) {
                Some(shape) => v.visit_enum(Shaped::new(shape, self)),
                None => Err(self.type_error(&super::shape::Expected(variants))),
            };
        }
        match &self.node.value {
            Value::String(s) => v
                .visit_enum(s.as_str().into_deserializer())
                .map_err(|e| self.locate(e)),
            _ => Err(self.type_error(&v)),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char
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
        let key = join_index(self.key, node.local_index.unwrap_or(i));
        seed.deserialize(NodeDe::new(node, key, self.sink))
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

impl<'de, 'a, I: Iterator<Item = (&'a String, &'a Entry)>> MapAccess<'de> for Map<'a, I> {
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
        seed.deserialize(NodeDe::new(node, join_key(self.key, name), self.sink))
    }
}

/// The three entries a [`Sourced`] reads: the value, its key and its source.
struct SourcedMap<'a> {
    de: Option<NodeDe<'a>>,
    key: Option<String>,
    source: Option<Source>,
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
            _ => {
                hand_over(self.source.take().ok_or_else(missing)?);
                seed.deserialize(().into_deserializer())
            }
        }
    }
}
