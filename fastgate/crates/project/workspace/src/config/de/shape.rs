//! A value that may be written in more than one shape, such as `run` as one command or as a list
//! of commands. Such a type is an enum with one variant per shape, named [`SHAPE`] for serde, so
//! the value's own form picks the variant and every error inside it keeps its place.

use super::error::{DeError, Kind};
use super::node::NodeDe;
use crate::config::tree::{Node, Value};
use serde::de::{DeserializeSeed, EnumAccess, IntoDeserializer, VariantAccess, Visitor};
use std::fmt;

/// The serde name of an enum whose variants are shapes: `switch` for true and false, `word`,
/// `number`, `words` for a list that starts with a word, `list` for any other list, and `table`.
pub(super) const SHAPE: &str = "$shape";

/// The variant that takes `node`, or `None` when no variant has its shape. A bare number or
/// true/false of a YAML file is a word where no variant wants it as what it is.
pub(super) fn shape_of(node: &Node, variants: &[&'static str]) -> Option<&'static str> {
    let names: &[&str] = match &node.value {
        Value::Bool(_) => &["switch"],
        Value::String(_) => &["word"],
        Value::Integer(_) => &["number"],
        Value::Table(_) => &["table"],
        Value::Array(items) => match items.first().map(|first| &first.value) {
            Some(Value::Array(_) | Value::Table(_)) => &["list", "words"],
            _ => &["words", "list"],
        },
        Value::Float(_) | Value::Datetime(_) => &[],
    };
    let text = node.written.is_some().then_some(&"word");
    names
        .iter()
        .chain(text)
        .find_map(|name| variants.iter().find(|variant| *variant == name).copied())
}

/// What a type error says the value may be.
pub(super) struct Expected(pub(super) &'static [&'static str]);

impl serde::de::Expected for Expected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, shape) in self.0.iter().enumerate() {
            f.write_str(match i {
                0 => "",
                _ if i + 1 == self.0.len() => " or ",
                _ => ", ",
            })?;
            f.write_str(match *shape {
                "switch" => "true or false",
                "word" => "a word",
                "number" => "a number",
                "words" => "a list of words",
                "list" => "a list",
                _ => "a table",
            })?;
        }
        Ok(())
    }
}

pub(super) struct Shaped<'a> {
    shape: &'static str,
    de: NodeDe<'a>,
}

impl<'a> Shaped<'a> {
    pub(super) fn new(shape: &'static str, de: NodeDe<'a>) -> Self {
        Self { shape, de }
    }
}

impl<'de, 'a> EnumAccess<'de> for Shaped<'a> {
    type Error = DeError;
    type Variant = Content<'a>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), DeError> {
        let name: serde::de::value::StrDeserializer<'_, DeError> = self.shape.into_deserializer();
        Ok((seed.deserialize(name)?, Content(self.de)))
    }
}

/// The value itself, read as what the chosen variant holds.
pub(super) struct Content<'a>(NodeDe<'a>);

impl<'de> VariantAccess<'de> for Content<'_> {
    type Error = DeError;

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, DeError> {
        seed.deserialize(self.0)
    }

    fn unit_variant(self) -> Result<(), DeError> {
        Err(misused())
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, _: V) -> Result<V::Value, DeError> {
        Err(misused())
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, DeError> {
        Err(misused())
    }
}

fn misused() -> DeError {
    DeError::new(Kind::Other, "a shape holds exactly one value")
}
