//! The cached suggestions each project has recorded.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    /// Historical cross-checkout credits in saved status documents.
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

/// One suggestion in the document. It has the same fields and serialized form as the analytics
/// insight it is copied from, so a reader of the document needs only this crate.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Insight {
    pub code: String,
    pub target: String,
    pub kind: UnitKind,
    pub subject: Option<String>,
    /// Units are part of each evidence key. A ratio of one is 10,000 basis points.
    pub evidence: BTreeMap<String, u64>,
    pub message: String,
    /// One existing inspection command as an argument vector.
    pub next: Vec<String>,
    /// Severity in the detector's own units, comparable for the same code and subject.
    pub strength: u64,
}

/// The kind of measured unit a suggestion is about.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnitKind {
    Test,
    Lint,
    Typecheck,
    Gate,
}

impl From<fastgate_analytics::insights::Insight> for Insight {
    fn from(found: fastgate_analytics::insights::Insight) -> Self {
        // Every field is named, so a field added to the analytics insight fails to build here.
        let fastgate_analytics::insights::Insight {
            code,
            target,
            kind,
            subject,
            evidence,
            message,
            next,
            strength,
        } = found;
        Self {
            code,
            target,
            kind: kind.into(),
            subject,
            evidence,
            message,
            next,
            strength,
        }
    }
}

impl From<fastgate_analytics::insights::UnitKind> for UnitKind {
    fn from(kind: fastgate_analytics::insights::UnitKind) -> Self {
        use fastgate_analytics::insights::UnitKind as Found;
        match kind {
            Found::Test => Self::Test,
            Found::Lint => Self::Lint,
            Found::Typecheck => Self::Typecheck,
            Found::Gate => Self::Gate,
        }
    }
}

/// Cumulative pre-gate observations for a project, as older status documents saved them. A run
/// whose CPU could not be measured is counted separately, so the measured CPU can be shown as a
/// floor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    pub runs: u64,
    pub cpu_usec: u64,
    pub unmeasured_runs: u64,
    pub foreground_hits: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_analytics::insights::{Insight as Found, UnitKind as FoundKind};

    #[test]
    fn a_copied_insight_serializes_exactly_as_the_analytics_one() {
        for (kind, subject) in [
            (FoundKind::Test, Some("case".to_owned())),
            (FoundKind::Lint, None),
            (FoundKind::Typecheck, None),
            (FoundKind::Gate, None),
        ] {
            let found = Found {
                code: "FG6910".into(),
                target: "unit".into(),
                kind,
                subject,
                evidence: BTreeMap::from([("case_median_ms".to_owned(), 24_000)]),
                message: "Split this long test.".into(),
                next: vec!["fastgate".into(), "last".into()],
                strength: 24_000,
            };
            let want = serde_json::to_value(&found).unwrap();
            let copied = Insight::from(found);
            assert_eq!(serde_json::to_value(&copied).unwrap(), want);
            assert_eq!(serde_json::from_value::<Insight>(want).unwrap(), copied);
        }
    }
}
