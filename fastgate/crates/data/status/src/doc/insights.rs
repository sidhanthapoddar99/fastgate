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
    /// `not-started`, `in-progress`, `fixed`, `dropped`, or one of two that fastgate works out.
    /// `not-addressed`: a person called it fixed and a refresh held it since.
    /// `gone`: it stopped after another version of fastgate than the one that last held it looked,
    /// so that version may not look for it any more.
    pub status: String,
    /// How many refreshes held it.
    pub seen: u64,
    /// How many refreshes in a row missed it since it was last seen.
    #[serde(default)]
    pub missing: u32,
    pub first_ms: u64,
    /// The run that first held it, and its version of fastgate; `None` when that is not known.
    #[serde(default)]
    pub first: Option<ShownBy>,
    /// When a refresh last held it; `None` for a key only a person set.
    pub last_seen_ms: Option<u64>,
    /// The run that last held it, in the same way.
    #[serde(default)]
    pub last: Option<ShownBy>,
    /// Who set the status it has; `None` when nobody did.
    #[serde(default)]
    pub set: Option<StatusSet>,
}

impl Tracked {
    /// The unit it is about, by its kind and its name, and the part of it, such as one test, when it
    /// is not about the whole. `None` when its key names none.
    pub fn about(&self) -> Option<(&str, &str, Option<&str>)> {
        let key = fastgate_analytics::insights::track::parts(&self.key)?;
        Some((key.kind, key.target, key.subject))
    }

    /// Nobody has to follow it any more.
    pub fn closed(&self) -> bool {
        use fastgate_analytics::insights::track::{GONE, Status};
        let closed = [Status::Fixed.word(), Status::Dropped.word(), GONE];
        closed.contains(&self.status.as_str())
    }

    /// A person set where it stands, and did not set it back to the start.
    pub fn marked(&self) -> bool {
        use fastgate_analytics::insights::track::{SetBy, Status};
        let person = SetBy::Person.word();
        let by_person = self.set.as_ref().is_some_and(|set| set.by == person);
        by_person && self.status != Status::NotStarted.word()
    }
}

/// How a suggestion got its status.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatusSet {
    /// `person`, or `fastgate` when it stopped finding the suggestion.
    pub by: String,
    pub at_ms: u64,
    /// The version of fastgate that wrote it; `None` when that is not known.
    pub fastgate: Option<String>,
}

/// The run that showed a suggestion or a failure cause.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ShownBy {
    /// Its version of fastgate.
    pub fastgate: String,
    /// What `fastgate analyze run` takes; `None` once the store no longer keeps the run.
    pub short_id: Option<String>,
}

impl From<fastgate_analytics::commands::ShownBy> for ShownBy {
    fn from(by: fastgate_analytics::commands::ShownBy) -> Self {
        Self {
            fastgate: by.fastgate,
            short_id: by.short_id,
        }
    }
}

impl From<fastgate_analytics::insights::track::Tracked> for Tracked {
    fn from(entry: fastgate_analytics::insights::track::Tracked) -> Self {
        Self {
            id: entry.id(),
            status: entry.shown().to_owned(),
            key: entry.key,
            seen: entry.seen,
            missing: entry.missing,
            first_ms: entry.first_ms,
            first: entry.first.map(ShownBy::from),
            last_seen_ms: entry.last_seen_ms,
            last: entry.last.map(ShownBy::from),
            set: entry.set.map(|set| StatusSet {
                by: set.by.word().to_owned(),
                at_ms: set.at_ms,
                fastgate: set.fastgate,
            }),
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

impl Insight {
    /// The key that names this suggestion across refreshes, as its history in `tracked` has it.
    pub fn key(&self) -> String {
        let subject = self.subject.as_deref();
        fastgate_analytics::insights::track::key_of(
            &self.code,
            self.kind.word(),
            &self.target,
            subject,
        )
    }
}

impl UnitKind {
    /// The word a document carries.
    pub fn word(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Lint => "lint",
            Self::Typecheck => "typecheck",
            Self::Gate => "gate",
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
    fn a_person_marks_one_and_fastgate_closes_one() {
        let of = |status: &str, by: Option<&str>| {
            let tracked = Tracked {
                key: "FG6914:lint:clippy:".into(),
                id: String::new(),
                status: status.into(),
                seen: 0,
                missing: 0,
                first_ms: 0,
                first: None,
                last_seen_ms: None,
                last: None,
                set: by.map(|by| StatusSet {
                    by: by.into(),
                    at_ms: 1,
                    fastgate: None,
                }),
            };
            (tracked.closed(), tracked.marked())
        };
        assert_eq!(of("not-started", None), (false, false));
        assert_eq!(of("not-started", Some("person")), (false, false));
        assert_eq!(of("in-progress", Some("person")), (false, true));
        assert_eq!(of("not-addressed", Some("person")), (false, true));
        assert_eq!(of("dropped", Some("person")), (true, true));
        assert_eq!(of("fixed", Some("fastgate")), (true, false));
        assert_eq!(of("gone", Some("fastgate")), (true, false));
    }

    #[test]
    fn a_followed_suggestion_says_what_it_is_about() {
        let of = |key: &str| Tracked {
            key: key.into(),
            id: String::new(),
            status: String::new(),
            seen: 0,
            missing: 0,
            first_ms: 0,
            first: None,
            last_seen_ms: None,
            last: None,
            set: None,
        };
        let one = of("FG6910:test:api:shop::a_cart: empties");
        let part = Some("shop::a_cart: empties");
        assert_eq!(one.about(), Some(("test", "api", part)));
        let whole = of("FG6914:lint:clippy:");
        assert_eq!(whole.about(), Some(("lint", "clippy", None)));
        assert_eq!(of("no key").about(), None);
    }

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
            let key = fastgate_analytics::insights::track::key(&found);
            let copied = Insight::from(found);
            assert_eq!(
                copied.key(),
                key,
                "the copy names its history as the original does"
            );
            assert_eq!(serde_json::to_value(&copied).unwrap(), want);
            assert_eq!(serde_json::from_value::<Insight>(want).unwrap(), copied);
        }
    }
}
