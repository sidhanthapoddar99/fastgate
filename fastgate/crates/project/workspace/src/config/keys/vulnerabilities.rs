//! `[vulnerabilities]`: what a project does with a known vulnerability in its packages, and how
//! this machine keeps its lists.

use crate::config::de::Sourced;
use crate::config::keys::skip::EndDate;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `[vulnerabilities]` of a project. Only the files the project commits set it, so everybody's
/// gate gives the same answer.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct VulnerabilitiesSection {
    /// The least severity that makes a gate red. A gate then also stops at anything that could
    /// not be checked, such as a list this machine never read. Without it a finding only warns.
    pub fail_on: FailOn,
    /// Lockfiles, and manifests without a lockfile, to leave out: globs relative to the project
    /// root, such as `examples/**`. Each one left out is counted and shown.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<Sourced<String>>,
    /// Whether a finding that only development needs can make a gate red. It is shown either way.
    pub development: bool,
    /// Findings the project accepts until a day it names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<Sourced<AcceptDef>>,
}

impl Default for VulnerabilitiesSection {
    fn default() -> Self {
        Self {
            fail_on: FailOn::None,
            exclude: Vec::new(),
            development: true,
            accept: Vec::new(),
        }
    }
}

/// The least severity that makes a gate red.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum FailOn {
    /// No finding makes a gate red.
    #[default]
    None,
    /// Every finding that has a severity.
    Low,
    /// Medium, high and critical ones.
    Medium,
    /// High and critical ones.
    High,
    /// Only critical ones.
    Critical,
}

impl FailOn {
    /// The severity's word, or `None` when no finding makes a gate red.
    pub const fn severity(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
            Self::Critical => Some("critical"),
        }
    }
}

/// `[[vulnerabilities.accept]]`: one advisory that never makes a gate red until a day the project
/// names. It stays visible, with the reason and the day.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AcceptDef {
    /// Any ID of the finding, such as `GHSA-xvch-5gv4-984h` or `CVE-2021-44906`.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub id: Sourced<String>,
    /// The one package it is accepted for. Without it, every package the advisory names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub package: Option<Sourced<String>>,
    /// Why the project may use the version for now.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub reason: Sourced<String>,
    /// The day from which the finding counts again, such as `2027-03-01`. The day begins at 00:00
    /// UTC on every machine.
    pub until: Sourced<EndDate>,
}

/// `[vulnerabilities]` of the global config: how this machine keeps the lists of known
/// vulnerabilities, which every project here shares.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct GlobalVulnerabilitiesSection {
    /// Check projects on this machine. Turned off, nothing is read or downloaded, and a project
    /// with `fail-on` cannot pass its gate here, because nobody knows then.
    pub enabled: bool,
    /// After how many days the lists are read again, beside a run and never in its way. Zero never
    /// reads them by itself, for a machine without a network.
    #[cfg_attr(feature = "schema", schemars(range(max = 30)))]
    pub refresh_days: u32,
    /// Keep npm's history of malicious packages too, about 220,000 records. The registry removes
    /// such a package within days, so this finds old lockfiles.
    pub npm_malware: bool,
}

/// The days `refresh-days` takes; 0 is never by itself.
pub const REFRESH_DAYS: std::ops::RangeInclusive<u32> = 0..=30;

impl Default for GlobalVulnerabilitiesSection {
    fn default() -> Self {
        Self {
            enabled: true,
            refresh_days: 1,
            npm_malware: false,
        }
    }
}
