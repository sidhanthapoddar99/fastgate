//! [`Sourced`]: a value that knows where it was written and under which key.

use crate::config::tree::source::Source;
use fastgate_diag::Diagnostic;
#[cfg(feature = "schema")]
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
#[cfg(feature = "schema")]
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
        code: &'static fastgate_diag::Code,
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

    /// The same error, located at the key `child` of this table, which may not be there.
    pub fn child_diagnostic(
        &self,
        child: &str,
        code: &'static fastgate_diag::Code,
        cause: impl fmt::Display,
    ) -> Diagnostic {
        let mut diag = self.diagnostic(code, cause);
        if let Some(place) = &mut diag.location {
            place.key = Some(format!("{}.{child}", self.key));
        }
        diag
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
pub(super) const SOURCED: &str = "$fastgate_workspace::config::Sourced";
/// The name of a type that reads a date, in TOML's own form or as text.
pub(in crate::config) const DATE: &str = "$fastgate_workspace::config::Date";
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
                "source" => source = given_source(map.next_value()?)?,
                other => return Err(de::Error::unknown_field(other, SOURCED_FIELDS)),
            }
        }
        let value = value.ok_or_else(|| de::Error::missing_field("value"))?;
        Ok(Sourced { value, source, key })
    }
}

/// The `source` field as it arrives: `()` from [`NodeDe`], whose source waits in the handoff, or
/// a source written out, from any other deserializer, which is kept as it is.
#[derive(Deserialize)]
#[serde(untagged)]
enum SourceField {
    Handed(()),
    Given(Source),
}

fn given_source<E: de::Error>(field: SourceField) -> Result<Source, E> {
    match field {
        SourceField::Given(source) => Ok(source),
        SourceField::Handed(()) => HANDOFF
            .with(|h| h.borrow_mut().take())
            .ok_or_else(|| E::custom("the value's source was not handed over")),
    }
}

/// A sourced value serialises as the bare value, so defaults in the JSON Schema read plainly.
impl<T: Serialize> Serialize for Sourced<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(s)
    }
}

#[cfg(feature = "schema")]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_written_out_survives_ordinary_serde() {
        let text = r#"{"value": "heavy", "key": "defaults.tier", "source": {"kind": "env", "var": "FASTGATE_TIER"}}"#;
        let s: Sourced<String> = serde_json::from_str(text).expect("reads");
        assert_eq!(
            s.source,
            Source::Env {
                var: "FASTGATE_TIER".into()
            }
        );
        assert_eq!(s.key, "defaults.tier");
    }

    #[test]
    fn a_unit_source_with_nothing_handed_over_is_an_error() {
        let text = r#"{"value": "heavy", "source": null}"#;
        assert!(serde_json::from_str::<Sourced<String>>(text).is_err());
    }
}
