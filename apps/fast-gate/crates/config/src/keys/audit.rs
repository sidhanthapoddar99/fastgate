//! Settings for observing inputs and promoting a target from advice to strict checks.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Audit {
    /// How many seconds an audit can seed a candidate input inventory.
    #[schemars(range(min = 1))]
    #[serde(deserialize_with = "positive_age")]
    pub max_age_seconds: u32,
    /// External roots that a provider can identify and whose observed paths are keyed separately.
    pub external: BTreeMap<String, External>,
    /// Project-relative roots produced by one of the project's named steps.
    pub derived: BTreeMap<String, String>,
}

impl Default for Audit {
    fn default() -> Self {
        Self {
            max_age_seconds: 7 * 24 * 60 * 60,
            external: BTreeMap::new(),
            derived: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct External {
    /// The absolute root containing the provider's files.
    pub root: String,
    /// A regular file under the root that identifies the installed provider.
    pub identity_file: String,
    /// Absolute aliases, each resolving beneath the identified root.
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct TargetAudit {
    /// Fail check on an undeclared read or a missing, incomplete or stale audit for this target.
    pub strict: bool,
    /// If set, inherit exactly these variables for a recorded command. An empty list inherits none.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "environment_names"
    )]
    #[schemars(extend("items" = {"type": "string", "pattern": "^[A-Za-z_][A-Za-z0-9_]*$"}))]
    pub environment: Option<Vec<String>>,
}

fn environment_names<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Vec<String>>, D::Error> {
    let names = Option::<Vec<String>>::deserialize(input)?;
    for name in names.iter().flatten() {
        let mut bytes = name.bytes();
        if !bytes
            .next()
            .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
            || !bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric())
        {
            return Err(serde::de::Error::custom(
                "audit environment entries must be variable names",
            ));
        }
    }
    Ok(names)
}

fn positive_age<'de, D: serde::Deserializer<'de>>(input: D) -> Result<u32, D::Error> {
    let value = u32::deserialize(input)?;
    if value == 0 {
        return Err(serde::de::Error::custom(
            "the maximum audit age must be greater than zero",
        ));
    }
    Ok(value)
}
