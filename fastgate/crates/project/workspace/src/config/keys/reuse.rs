//! [`Reuse`]: a key that takes the word `"whole"`, true or false.

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;

/// Which earlier passes a run may reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reuse {
    /// A whole target's, a part's of one that changed, and a single Rust case's.
    #[default]
    Parts,
    /// A whole target's only.
    Whole,
    /// None, as if every run had `--no-cache`.
    Nothing,
}

impl Serialize for Reuse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Parts => serializer.serialize_bool(true),
            Self::Whole => serializer.serialize_str("whole"),
            Self::Nothing => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for Reuse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl de::Visitor<'_> for Visitor {
            type Value = Reuse;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("\"whole\", true or false")
            }

            fn visit_bool<E: de::Error>(self, on: bool) -> Result<Self::Value, E> {
                Ok(if on { Reuse::Parts } else { Reuse::Nothing })
            }

            fn visit_str<E: de::Error>(self, word: &str) -> Result<Self::Value, E> {
                match word {
                    "whole" => Ok(Reuse::Whole),
                    _ => Err(E::invalid_value(de::Unexpected::Str(word), &self)),
                }
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

#[cfg(feature = "schema")]
impl JsonSchema for Reuse {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Reuse".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "oneOf": [
                { "const": true, "description": "The pass of a whole target, of the packages of a \
        Rust target that a change reaches, of each Vitest or Jest test file that an edit does not \
        reach, and on Linux of each Rust case that opened nothing that changed." },
                { "const": "whole", "description": "The pass of a whole target only. fastgate then \
        records no files that a test opens." },
                { "const": false, "description": "None. Every run behaves as with `--no-cache`." }
            ]
        })
    }
}
