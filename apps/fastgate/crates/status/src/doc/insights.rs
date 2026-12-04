//! The cached suggestions each project has recorded.

use crate::insights::Insight;
use crate::insights::speculation::Metrics;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectInsights {
    pub projects: Vec<InsightProject>,
    /// When this machine view read the cached snapshots.
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsightProject {
    pub project: String,
    /// When this project's snapshot was calculated.
    pub read_at_ms: u64,
    pub suggestions: Vec<Insight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pregate: Option<Metrics>,
    /// Credits observed by the optional listener. Absence means no credits were observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross_checkout: Option<CrossCheckoutCredits>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossCheckoutCredits {
    pub hits: u64,
    pub coverage: CrossCheckoutCoverage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CrossCheckoutCoverage {
    /// A missing listener or dropped notices leave gaps in the observations.
    Partial,
}
