//! Each file in `.fastgate/rules/` holds a table of named project rules.

use super::words::{Text, Texts};
use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use crate::config::keys::project::NAME_PATTERN;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// Only a need can start beside a matched file. Neither form can climb to a parent.
#[cfg(feature = "schema")]
const ROOT_STEP: &str = "(^|/)[.]{1,2}(/|$)";
#[cfg(feature = "schema")]
const NEED_STEP: &str = "(^|/)[.][.](/|$)|/[.](/|$)|^[.]/?$";

/// Project rules, each with a name unique across all rule files.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(extend("propertyNames" = {"pattern": NAME_PATTERN})))]
pub struct RuleFile(pub BTreeMap<String, Sourced<Rule>>);

/// What happens when a rule finds something.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum InspectLevel {
    /// Show the finding.
    #[default]
    Hint,
    /// Show the finding and fail the gate.
    Fail,
}

/// One rule about folder contents or paths required for each matching file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", schemars(extend(
    "allOf" = [
        {"oneOf": [{"required": ["folder"]}, {"required": ["for-each"]}]},
        {"oneOf": [
            {"required": ["holds-only"]}, {"required": ["holds-never"]}, {"required": ["needs"]}
        ]}
    ],
    "dependentRequired" = {
        "holds-only": ["folder"], "holds-never": ["folder"], "needs": ["for-each"]
    }
)))]
pub struct Rule {
    /// Why the project needs this rule.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub why: Text,
    /// Set `fail` to stop the gate on a finding. A rule matching nothing always fails. Normal: `hint`.
    #[serde(default)]
    pub level: InspectLevel,
    /// What to do when the rule finds a problem.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub instead: Option<Text>,
    /// Paths the rule leaves out, each with a reason.
    #[serde(default)]
    pub except: Vec<Exception>,
    /// The folders whose immediate contents the rule checks.
    #[cfg_attr(feature = "schema", schemars(extend("not" = {"type": "string", "pattern": ROOT_STEP})))]
    pub folder: Option<Text>,
    /// The only names allowed in each folder. End a folder name with a slash.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    #[cfg_attr(feature = "schema", schemars(extend("not" = {"contains": {"type": "string", "pattern": ROOT_STEP}})))]
    pub holds_only: Option<Sourced<Texts>>,
    /// Names forbidden in each folder.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    #[cfg_attr(feature = "schema", schemars(extend("not" = {"contains": {"type": "string", "pattern": ROOT_STEP}})))]
    pub holds_never: Option<Sourced<Texts>>,
    /// Check each matching file, or each value read from it.
    pub for_each: Option<ForEach>,
    /// Required paths start at the project root or, with `./`, beside the matched file.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    #[cfg_attr(feature = "schema", schemars(extend("not" = {"contains": {"type": "string", "pattern": NEED_STEP}})))]
    pub needs: Option<Sourced<Texts>>,
}

/// A place where a rule does not apply.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Exception {
    /// A project-relative path or glob.
    #[cfg_attr(feature = "schema", schemars(extend("not" = {"type": "string", "pattern": ROOT_STEP})))]
    pub path: Text,
    /// Why the rule may skip this path.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub reason: Text,
}

/// Give `value` and `reads` together or omit both to check each file once.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(extend(
    "dependentRequired" = {"value": ["reads"], "reads": ["value"]}
)))]
pub struct ForEach {
    /// A project-relative glob for the files to check.
    #[cfg_attr(feature = "schema", schemars(extend("not" = {"type": "string", "pattern": ROOT_STEP})))]
    pub file: Text,
    /// A dotted key inside each file.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub value: Option<Text>,
    /// How the value spells the names, such as `<group>.<item>`.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub reads: Option<Text>,
}
