//! `~/.fastgate/fastgate.yaml` and `~/.fastgate/languages/`: this computer's settings, and of a
//! project's settings only those that can't change a result.

use super::words::Text;
use crate::config::de::Sourced;
use crate::config::keys::global::{RamSection, Reserve, RetentionSection, RunGraph};
use crate::config::keys::project::LogSection;
use crate::config::keys::resource::Limits;
use crate::config::keys::share_builds::ShareBuilds;
use crate::config::keys::vulnerabilities::GlobalVulnerabilitiesSection;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Deserialize;

/// `~/.fastgate/fastgate.yaml`, or `$FASTGATE_HOME/fastgate.yaml`: this computer, for all projects.
/// Every fastgate version on the computer reads it, so a key that this version does not know is
/// only a warning.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = "~/.fastgate/fastgate.yaml"))]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Home {
    /// Normal values for every check of every project. A project's value wins.
    pub checks: HomeChecks,
    /// Look once a day for a newer fastgate. Normal: `true`.
    pub check_updates: Option<Sourced<bool>>,
    /// Show hints after a run, such as a test that got slower. Normal: `true`.
    pub show_insights: Option<Sourced<bool>>,
    /// Whether each run writes down what its checks read and gave: `off`, `beside` the passes, or so
    /// that this record can `decide` what runs. Normal: `beside`.
    pub run_graph: Option<Sourced<RunGraph>>,
    /// What stays free for other programs, and how the runs share the rest.
    pub reserve: Reserve,
    /// Builds in memory.
    pub ram: RamSection,
    /// How long fastgate keeps what it stored.
    pub retention: RetentionSection,
    /// Where each run writes its log.
    pub log: LogSection,
    /// How this computer keeps the lists of known vulnerabilities.
    pub vulnerabilities: GlobalVulnerabilitiesSection,
    /// The limits of what fastgate starts for a test.
    pub resources: Limits,
}

/// Normal values for every check of every project. A limit can stop a check and never makes it
/// green, so it may stand here.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct HomeChecks {
    /// How long one whole check may take. Normal: `60m`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub limit: Option<Text>,
    /// How long one single test may take. Normal: `30s`.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = fastgate_base::duration::PATTERN), length(min = 1)))]
    pub case_limit: Option<Text>,
    /// Whether tests and tools may use more than one thread at once. Normal: `true`.
    pub parallel: Option<Sourced<bool>>,
    /// Stop after the first red test. Normal: `true`.
    pub fail_fast: Option<Sourced<bool>>,
}

/// `~/.fastgate/languages/rust.yaml`: where this computer builds.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(title = "~/.fastgate/languages/rust.yaml")
)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct HomeRust {
    /// Cargo's build folder. Normal: what Cargo picks.
    pub target_dir: Option<Text>,
    /// Whether worktrees take turns on Cargo build folders in fastgate's home. Normal: `auto`.
    pub share_builds: Option<Sourced<ShareBuilds>>,
}
