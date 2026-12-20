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
    /// Each suggestion followed over time, also one that stopped, and each status a person set.
    #[serde(default)]
    pub tracked: Vec<Tracked>,
}

/// One suggestion's history: how often it was seen and where it stands.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Tracked {
    /// The detector, the unit and the subject, which name it across refreshes.
    pub key: String,
    /// The key's short form, which `fastgate improve set` takes.
    pub id: String,
    pub first_ms: u64,
    /// When a refresh last held it; `None` for a key only a person set.
    pub last_seen_ms: Option<u64>,
    /// How many refreshes held it.
    pub seen: u64,
    /// How many refreshes in a row missed it since.
    pub missing: u32,
    /// `not-started`, `in-progress`, `fixed`, `dropped`, or `not-addressed`: a person called it
    /// fixed and a refresh held it since.
    pub status: String,
    /// `person` or `fastgate`, with when, once someone set the status.
    pub set_by: Option<String>,
    pub set_ms: Option<u64>,
    /// The suggestion as it was last seen.
    pub last: Option<Insight>,
}

impl From<fastgate_analytics::insights::track::Tracked> for Tracked {
    fn from(entry: fastgate_analytics::insights::track::Tracked) -> Self {
        use fastgate_analytics::insights::track::SetBy;
        let (status, id) = (entry.shown().to_owned(), entry.id());
        let by = entry.set.map(|(by, at)| match by {
            SetBy::Person => ("person".to_owned(), at),
            SetBy::Fastgate => ("fastgate".to_owned(), at),
        });
        Self {
            key: entry.key,
            id,
            first_ms: entry.first_ms,
            last_seen_ms: entry.last_seen_ms,
            seen: entry.seen,
            missing: entry.missing,
            status,
            set_by: by.as_ref().map(|(by, _)| by.clone()),
            set_ms: by.map(|(_, at)| at),
            last: entry.last.map(Insight::from),
        }
    }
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
