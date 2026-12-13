//! [`ShareBuilds`]: a key that takes the word `"auto"`, true or false.

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;

/// Which checkouts take turns on the project's Cargo build folders in fastgate's home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShareBuilds {
    /// Linked Git worktrees.
    #[default]
    Auto,
    Always,
    Never,
}

impl Serialize for ShareBuilds {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Always => serializer.serialize_bool(true),
            Self::Never => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for ShareBuilds {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl de::Visitor<'_> for Visitor {
            type Value = ShareBuilds;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("\"auto\", true or false")
            }

            fn visit_bool<E: de::Error>(self, on: bool) -> Result<Self::Value, E> {
                Ok(if on {
                    ShareBuilds::Always
                } else {
                    ShareBuilds::Never
                })
            }

            fn visit_str<E: de::Error>(self, word: &str) -> Result<Self::Value, E> {
                match word {
                    "auto" => Ok(ShareBuilds::Auto),
                    _ => Err(E::invalid_value(de::Unexpected::Str(word), &self)),
                }
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

#[cfg(feature = "schema")]
impl JsonSchema for ShareBuilds {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ShareBuilds".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "oneOf": [
                { "const": "auto", "description": "Linked Git worktrees share. The main checkout, \
        a separate clone and a project without Git build in their own folder." },
                { "const": true, "description": "Every checkout shares. A run that cannot says so in a warning." },
                { "const": false, "description": "Every checkout builds in its own folder." }
            ]
        })
    }
}
