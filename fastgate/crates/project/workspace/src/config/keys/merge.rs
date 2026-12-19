//! `[merge]`: how `fastgate merge` lands a branch in this project.

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `[merge]`: where branches land and the project's own commands around a landing.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MergeSection {
    /// The branch that branches land on. Without it, the branch `origin/HEAD` names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub into: Option<Sourced<String>>,
    /// The project's version command, as a program and its arguments. It runs in the merged
    /// checkout before the gate, and what it changes is committed on the branch. `{base}` becomes
    /// the old tip of the branch that receives the merge. fastgate never sets a version itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub version: Vec<Sourced<String>>,
    /// A command, as a program and its arguments, that runs in the receiving branch's checkout
    /// once a branch has landed, such as one that tags a version. `{commit}` becomes the landed
    /// commit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<Sourced<String>>,
}
