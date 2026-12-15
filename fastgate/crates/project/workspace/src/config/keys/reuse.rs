//! [`Reuse`]: a key that takes the word `"whole"` or `"opened"`, true or false.

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;

/// Which earlier passes a run may reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reuse {
    /// A whole target's, and the packages' of a Rust target that a change reaches.
    #[default]
    Parts,
    /// As `Parts`, and also each Vitest or Jest test file's and each Rust case's whose opened
    /// files did not change. A trial: known cases can keep a wrong pass.
    Opened,
    /// A whole target's only.
    Whole,
    /// None, as if every run had `--no-cache`.
    Nothing,
}

impl Serialize for Reuse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Parts => serializer.serialize_bool(true),
            Self::Opened => serializer.serialize_str("opened"),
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
                f.write_str("\"whole\", \"opened\", true or false")
            }

            fn visit_bool<E: de::Error>(self, on: bool) -> Result<Self::Value, E> {
                Ok(if on { Reuse::Parts } else { Reuse::Nothing })
            }

            fn visit_str<E: de::Error>(self, word: &str) -> Result<Self::Value, E> {
                match word {
                    "whole" => Ok(Reuse::Whole),
                    "opened" => Ok(Reuse::Opened),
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
                { "const": true, "description": "The pass of a whole target, and of the packages \
        of a Rust target that a change reaches. fastgate records no files that a test opens." },
                { "const": "opened", "description": "A trial. As `true`, and also the pass of each \
        Vitest or Jest test file that an edit does not reach, and on Linux of each Rust case that \
        opened nothing that changed. It records the files each test opens. It can still keep a \
        wrong pass in cases that are known and being fixed, such as a folder link that now points \
        elsewhere." },
                { "const": "whole", "description": "The pass of a whole target only." },
                { "const": false, "description": "None. Every run behaves as with `--no-cache`." }
            ]
        })
    }
}
