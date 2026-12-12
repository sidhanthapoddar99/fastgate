//! The Cargo test-profile fields fastgate can override.

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de};

/// Overrides for the default Cargo test profile. Omitted fields keep Cargo's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TestProfile {
    /// Optimization level: 0 through 3, or "s" or "z".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opt_level: Option<OptLevel>,
    /// Debug information level. Use 0, 1, 2, false, true, "none", "line-directives-only",
    /// "line-tables-only", "limited", or "full".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug: Option<DebugInfo>,
    /// Whether Cargo requests incremental compilation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incremental: Option<bool>,
}

impl TestProfile {
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    /// Equivalent Cargo spellings share a build and a test result.
    pub(crate) fn normalized(self) -> Self {
        use DebugInfo::{Flag, Level, Named};
        Self {
            debug: self.debug.map(|debug| match debug {
                Flag(false) | Named(DebugName::None) => Level(0),
                Named(DebugName::Limited) => Level(1),
                Flag(true) | Named(DebugName::Full) => Level(2),
                other => other,
            }),
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum OptLevel {
    Level(
        #[serde(deserialize_with = "level::<3, _>")]
        #[cfg_attr(feature = "schema", schemars(range(max = 3)))]
        u8,
    ),
    Size(SizeMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum SizeMode {
    S,
    Z,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum DebugInfo {
    Level(
        #[serde(deserialize_with = "level::<2, _>")]
        #[cfg_attr(feature = "schema", schemars(range(max = 2)))]
        u8,
    ),
    Flag(bool),
    Named(DebugName),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum DebugName {
    None,
    LineDirectivesOnly,
    LineTablesOnly,
    Limited,
    Full,
}

fn level<'de, const MAX: u8, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let n = u8::deserialize(d)?;
    if n <= MAX {
        Ok(n)
    } else {
        Err(de::Error::invalid_value(
            de::Unexpected::Unsigned(n.into()),
            &"a Cargo profile level",
        ))
    }
}
