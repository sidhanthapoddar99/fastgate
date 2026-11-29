//! [`Sourced`]: a value that knows where it was written and under which key.

use crate::tree::source::Source;
use fast_gate_diag::Diagnostic;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{self, MapAccess, Visitor};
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
        let mut diag = Diagnostic::error(code, format!("`{}`: {cause}", self.key));
        if code.next.is_none()
            && let Some(next) = super::error::explain_hint(&self.key)
        {
            diag = diag.next(next);
        }
        self.source.place(diag, &self.key)
    }
}

thread_local! {
    /// The source [`NodeDe`] hands to the [`Sourced`] it is reading. It goes beside serde, not
    /// through it, so a path that is not UTF-8 arrives exactly as it is.
    static HANDOFF: RefCell<Option<Source>> = const { RefCell::new(None) };
}

/// Puts the source of the value being read where the next `Sourced` takes it.
pub(super) fn hand_over(source: Source) {
    HANDOFF.with(|h| *h.borrow_mut() = Some(source));
}

/// The struct name [`NodeDe`] recognises to hand over a source. No real struct has it.
pub(super) const SOURCED: &str = "$fast_gate_config::Sourced";
pub(super) const SOURCED_FIELDS: &[&str] = &["value", "key", "source"];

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
                "source" => {
                    map.next_value::<de::IgnoredAny>()?;
                    source = HANDOFF.with(|h| h.borrow_mut().take()).unwrap_or_default();
                }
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
