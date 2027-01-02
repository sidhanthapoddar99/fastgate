//! `.fastgate/fastgate.yaml`: the project's own settings, and the normal values of every check.

use super::words::{Env, Reuse, Text, Texts};
use crate::config::de::Sourced;
use crate::config::keys::gate::GateRung;
use crate::config::keys::merge::MergeSection;
use crate::config::keys::project::EnvMode;
use crate::config::keys::secrets::SecretsSection;
use crate::config::keys::vulnerabilities::VulnerabilitiesSection;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `.fastgate/fastgate.yaml`. The folder that holds `.fastgate/` is the project's main folder, and
/// every path starts there.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = ".fastgate/fastgate.yaml"))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Project {
    /// The oldest fastgate that may read this config, such as `0.9.0`. It is read before any other
    /// key. Normal: none, so every fastgate tries.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::version::VERSION_PATTERN)))]
    pub min_version: Option<Text>,
    /// The project's name in fastgate's home. Normal: the Git folder that its worktrees share.
    pub id: Option<Text>,
    /// The normal values for every check: lint, format, type check, tests and `custom`. A boundary
    /// writes one again only for an exception.
    #[serde(default)]
    pub checks: Checks,
    /// The kinds of check that `fastgate run` leaves out on purpose.
    #[serde(default)]
    pub gate: Gate,
    /// Where `fastgate merge` lands a branch, and the project's commands around it.
    #[serde(default)]
    pub merge: MergeSection,
    /// What this project does with a known vulnerability in its packages.
    #[serde(default)]
    pub vulnerabilities: VulnerabilitiesSection,
    /// What this project does with a leaked key.
    /// By default, the check finds keys with a shape of their own, not passwords.
    #[serde(default)]
    pub secrets: SecretsSection,
    /// Warnings that make a run red. Normal: none.
    #[serde(default)]
    pub strict: Vec<Sourced<Strict>>,
}

/// The normal values for every check. All of them are optional.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Checks {
    /// How long one whole check may take. Past it, the check is stopped and is not green. Normal:
    /// `60m`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub limit: Option<Text>,
    /// How long a test may take before a pass warns with FG6011. Normal: `30s`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Whether tests and tools may use more than one thread at once. Normal: `true`.
    pub parallel: Option<Sourced<bool>>,
    /// Stop after the first red test. Normal: `true`.
    pub fail_fast: Option<Sourced<bool>>,
    /// Which earlier passes count: `true`, `whole` for whole checks only, or `false` for none. A
    /// boundary or a check can have another value, but none reuses a pass after `false` here.
    /// Normal: `true`.
    pub reuse: Option<Sourced<Reuse>>,
    /// Words that go before every program of a check, a recipe and a service, such as
    /// `[mise, exec, --]`. Normal: none.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub wrap: Option<Sourced<Vec<String>>>,
    /// Variables of every check. Recipes and services do not get them. Normal: none.
    #[serde(default)]
    pub env: Env,
    /// What the checks see of your shell.
    #[serde(default)]
    pub variables: Variables,
    /// Folders of the inherited program search path.
    #[serde(default)]
    pub path: SearchPath,
    /// Names in a script that are data and not a program, by the script's path. Normal: none.
    #[serde(default)]
    pub data_names: BTreeMap<String, Sourced<Vec<String>>>,
}

/// Which folders every tool lookup and check gets from the shell.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SearchPath {
    /// Absolute folders to omit from the inherited PATH before tool lookup, reuse and execution.
    /// A PATH that the project sets itself still applies. Normal: none.
    #[serde(default)]
    pub remove: Texts,
}

/// What the checks see of your shell.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Variables {
    /// `inherit`: everything but the noise of a session. `strict`: only the names in `keep`, the
    /// variables that this config sets, and those that the tools need. Normal: `inherit`.
    pub mode: Option<Sourced<EnvMode>>,
    /// Names that always reach the checks, the recipes and the services. Normal: none.
    #[serde(default)]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::config::session_environment::pass_env_schema")
    )]
    pub keep: Texts,
    /// Names that never reach them. Normal: none.
    #[serde(default)]
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::config::session_environment::schema")
    )]
    pub remove: Texts,
}

/// The kinds of check that `fastgate run` leaves out on purpose.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Gate {
    /// The kinds of check that this project has none of, on purpose: `lint`, `typecheck`. Without
    /// it, a run goes on too, and names the code that no tool looked at. Normal: none.
    #[serde(default)]
    pub without: Vec<Sourced<GateRung>>,
}

/// A warning that `strict` turns into a fault of the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Strict {
    /// A changed file that belongs to no boundary, of any kind but a document. It goes into a
    /// boundary or into `.fastignore`.
    UnownedCode,
}
