//! Project settings for leaked keys.

use super::skip::EndDate;
use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What the gate does about leaked keys.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(default, deny_unknown_fields)]
pub struct SecretsSection {
    /// Whether to check the change for leaked keys and what to do with a finding.
    pub level: Level,
    /// The least confidence that counts as a finding.
    pub sure: Sure,
    /// Paths to leave out of the check, as globs from the project root.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<Sourced<String>>,
    /// Findings to show with a reason without failing the gate.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<AcceptSecret>,
}

/// What happens when the check finds something.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Leave the check out of the gate. A check by hand still runs as a hint.
    #[default]
    Off,
    /// Show the finding.
    Hint,
    /// Show the finding and fail the gate. Stop the gate if the check could not finish.
    Fail,
}

/// How sure the tool is, from least to most.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Sure {
    Low,
    Medium,
    #[default]
    High,
}

impl Sure {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// A key the project accepts.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AcceptSecret {
    /// The key's SHA-256 fingerprint, 64 lowercase hex digits. Never write the key here.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = "^[0-9a-f]{64}$")))]
    pub fingerprint: Sourced<String>,
    /// Why the finding may stay.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub reason: Sourced<String>,
    /// The day it counts again, starting at midnight UTC. Normal: no expiry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<Sourced<EndDate>>,
}

/// A fingerprint in a project file must use the same spelling as the tool's.
pub fn valid_fingerprint(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
