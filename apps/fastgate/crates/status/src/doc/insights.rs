//! The cached suggestions each project has recorded.

use crate::insights::Insight;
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
}
