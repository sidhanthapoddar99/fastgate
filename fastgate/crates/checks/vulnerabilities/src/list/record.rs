//! One OSV record, cut down to what a check needs.

use crate::language::Language;
use crate::severity::Severity;
use crate::version::{Edge, Range, Version, Within, within};
use serde::{Deserialize, Serialize};

/// The longest title kept. A record's own page holds the rest.
const LONGEST_TITLE: usize = 160;

/// What an advisory is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// The package is unmaintained or unsound, or its authors give another notice.
    Notice,
    Vulnerability,
    /// The package was published to do harm.
    Malware,
}

/// What the table keeps of one advisory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Advisory {
    pub(crate) id: String,
    pub(crate) aliases: Vec<String>,
    pub(crate) modified: String,
    pub(crate) title: String,
    pub(crate) severity: Option<Severity>,
    pub(crate) kind: Kind,
    /// Empty for a withdrawn record, whose row still says which change of it was read.
    pub(crate) affected: Vec<Affected>,
}

/// The versions of one package an advisory is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Affected {
    /// In the registry's own spelling.
    pub(crate) name: String,
    pub(crate) versions: Versions,
}

/// Ranges, and the single versions no range covers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Versions {
    #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) ranges: Vec<Range>,
    #[serde(rename = "v", default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) single: Vec<String>,
}

impl Advisory {
    /// Reads a record as OSV writes it, for one language. A record about other languages too keeps
    /// only this one's packages.
    pub(crate) fn read(language: Language, bytes: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(bytes).map(|raw| Self::from_raw(language, raw))
    }

    pub(crate) fn from_raw(language: Language, raw: Raw) -> Self {
        let mine = |entry: &RawAffected| {
            let named = entry.package.as_ref();
            // An ecosystem can carry a release after a colon, such as `Debian:12`.
            named.is_some_and(|package| package.ecosystem.split(':').next() == Some(language.osv()))
        };
        let entries: Vec<_> = raw.affected.into_iter().filter(mine).collect();
        let kind = kind(&raw.id, &entries);
        let word = raw.database_specific.severity.as_deref();
        let severity = match kind {
            Kind::Malware => Some(Severity::Critical),
            _ => word.and_then(Severity::named).or_else(|| {
                let own = entries.iter().flat_map(|entry| &entry.severity);
                let vectors = raw.severity.iter().chain(own);
                vectors.filter_map(|s| Severity::scored(&s.score)).max()
            }),
        };
        let affected = match raw.withdrawn {
            Some(_) => Vec::new(),
            None => (entries.into_iter())
                .filter_map(|entry| entry.keep(language))
                .collect(),
        };
        let title = raw.summary.lines().next().unwrap_or_default().trim();
        Self {
            title: title.chars().take(LONGEST_TITLE).collect(),
            id: raw.id,
            aliases: raw.aliases,
            modified: raw.modified,
            severity,
            kind,
            affected,
        }
    }
}

fn kind(id: &str, entries: &[RawAffected]) -> Kind {
    let notice = |entry: &RawAffected| entry.database_specific.informational.is_some();
    if id.starts_with("MAL-") {
        Kind::Malware
    } else if !entries.is_empty() && entries.iter().all(notice) {
        Kind::Notice
    } else {
        Kind::Vulnerability
    }
}

/// A record as OSV writes it. Fields this program does not use are skipped.
#[derive(Debug, Deserialize)]
pub(crate) struct Raw {
    id: String,
    modified: String,
    withdrawn: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    aliases: Vec<String>,
    #[serde(default, deserialize_with = "or_default")]
    summary: String,
    #[serde(default, deserialize_with = "or_default")]
    severity: Vec<RawSeverity>,
    #[serde(default, deserialize_with = "or_default")]
    affected: Vec<RawAffected>,
    #[serde(default, deserialize_with = "or_default")]
    database_specific: RawWord,
}

#[derive(Debug, Default, Deserialize)]
struct RawWord {
    /// A word in GitHub's records. Another source may put something else here.
    #[serde(default, deserialize_with = "text")]
    severity: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawSeverity {
    score: String,
}

#[derive(Debug, Deserialize)]
struct RawAffected {
    package: Option<RawPackage>,
    #[serde(default, deserialize_with = "or_default")]
    ranges: Vec<RawRange>,
    #[serde(default, deserialize_with = "or_default")]
    versions: Vec<String>,
    #[serde(default, deserialize_with = "or_default")]
    severity: Vec<RawSeverity>,
    #[serde(default, deserialize_with = "or_default")]
    database_specific: RawKnown,
}

#[derive(Debug, Default, Deserialize)]
struct RawKnown {
    #[serde(default, deserialize_with = "text")]
    informational: Option<String>,
    /// GitHub's upper bound where no version has a fix, such as `<= 1.4.0`.
    #[serde(default, deserialize_with = "text")]
    last_known_affected_version_range: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawPackage {
    ecosystem: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct RawRange {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, deserialize_with = "or_default")]
    events: Vec<serde_json::Map<String, serde_json::Value>>,
}

fn or_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    from: D,
) -> Result<T, D::Error> {
    Option::<T>::deserialize(from).map(Option::unwrap_or_default)
}

fn text<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    let value = serde_json::Value::deserialize(from)?;
    Ok(value.as_str().map(str::to_owned))
}

impl RawAffected {
    /// `None` when the entry names no version at all. One that names commits alone gets a range
    /// that never compares, because it says that some versions are affected.
    fn keep(self, language: Language) -> Option<Affected> {
        let known = self.database_specific.last_known_affected_version_range;
        let known = known.as_deref().and_then(upper_bound);
        let commits = self.ranges.iter().any(|range| range.kind == "GIT");
        let mut ranges: Vec<Range> = (self.ranges.into_iter())
            .filter(|range| range.kind != "GIT")
            .map(|range| match range.kind.as_str() {
                "SEMVER" | "ECOSYSTEM" => range.events.into_iter().flatten().map(event).collect(),
                _ => vec![NOBODY_KNOWS],
            })
            .collect();
        if commits && ranges.is_empty() && self.versions.is_empty() {
            ranges.push(vec![NOBODY_KNOWS]);
        }
        for range in &mut ranges {
            let open = range.iter().all(|(edge, _)| *edge == Edge::Introduced);
            if let Some(known) = known.as_ref().filter(|_| open) {
                range.push(known.clone());
            }
        }
        let covered = |text: &String| {
            Version::read(language, text).is_some_and(|version| {
                let mut each = ranges.iter().map(|r| within(language, &version, r));
                each.any(|within| matches!(within, Within::Yes(_)))
            })
        };
        let single: Vec<String> = (self.versions.into_iter())
            .filter(|text| !covered(text))
            .collect();
        let versions = Versions { ranges, single };
        (versions != Versions::default()).then(|| Affected {
            name: language.name(&self.package.map(|p| p.name).unwrap_or_default()),
            versions,
        })
    }
}

/// An event this program does not know gets a bound that never compares, so a match on its range is
/// unknown and never "not affected".
fn event((key, value): (String, serde_json::Value)) -> (Edge, String) {
    let text = value.as_str().unwrap_or("?").to_owned();
    match key.as_str() {
        "introduced" => (Edge::Introduced, text),
        "fixed" => (Edge::Fixed, text),
        "last_affected" => (Edge::Last, text),
        "limit" => (Edge::Before, text),
        _ => NOBODY_KNOWS,
    }
}

/// A bound that never compares.
const NOBODY_KNOWS: (Edge, String) = (Edge::Before, String::new());

fn upper_bound(range: &str) -> Option<(Edge, String)> {
    let range = range.trim();
    let (edge, version) = match range.strip_prefix("<=") {
        Some(version) => (Edge::Last, version),
        None => (Edge::Before, range.strip_prefix('<')?),
    };
    Some((edge, version.trim().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(language: Language, record: &Value) -> Advisory {
        Advisory::read(language, record.to_string().as_bytes()).expect("a record")
    }

    fn package(name: &str, ecosystem: &str, rest: &Value) -> Value {
        let mut entry = json!({ "package": { "name": name, "ecosystem": ecosystem } });
        let rest = rest.as_object().expect("an object").clone();
        entry.as_object_mut().expect("an object").extend(rest);
        entry
    }

    #[test]
    fn a_record_keeps_the_versions_of_its_own_language() {
        let ranges =
            json!([{ "type": "SEMVER", "events": [{"introduced": "0"}, {"fixed": "1.2.0"}] }]);
        let entry = json!({ "ranges": ranges, "versions": ["1.0.0", "1.2.0", "odd"] });
        let read = read(
            Language::Rust,
            &json!({
                "id": "GHSA-1", "modified": "2026-01-01T00:00:00Z", "aliases": ["CVE-1"],
                "summary": "First line\nsecond", "database_specific": { "severity": "MODERATE" },
                "affected": [
                    package("a_b", "crates.io", &entry),
                    package("other", "npm", &entry),
                    package("commits", "crates.io", &json!({ "ranges": [{ "type": "GIT", "events": [{"introduced": "0"}] }] })),
                ],
            }),
        );
        assert_eq!(read.title, "First line");
        assert_eq!(read.severity, Some(Severity::Medium));
        assert_eq!(read.kind, Kind::Vulnerability);
        // Only commits say nothing about a version, so nobody knows.
        assert_eq!(read.affected.len(), 2, "{read:?}");
        let version = Version::read(Language::Rust, "1.0.0").expect("a version");
        let commits = &read.affected[1].versions.ranges[0];
        assert_eq!(within(Language::Rust, &version, commits), Within::Unknown);
        assert_eq!(read.affected[0].name, "a-b");
        // 1.0.0 is in the range. 1.2.0 is named beside it, and `odd` cannot be compared.
        assert_eq!(read.affected[0].versions.single, ["1.2.0", "odd"]);
    }

    #[test]
    fn a_range_without_an_end_takes_the_last_version_known_to_be_affected() {
        let one = |known: &str| {
            let entry = json!({
                "ranges": [{ "type": "SEMVER", "events": [{"introduced": "1.0.0"}] }],
                "database_specific": { "last_known_affected_version_range": known },
            });
            let record = json!({ "id": "GHSA-1", "modified": "", "affected": [package("a", "npm", &entry)] });
            read(Language::Npm, &record).affected[0].versions.ranges[0].clone()
        };
        assert_eq!(one("<= 1.4.0")[1], (Edge::Last, "1.4.0".to_owned()));
        assert_eq!(one("< 1.4.0")[1], (Edge::Before, "1.4.0".to_owned()));
        assert_eq!(one("odd").len(), 1, "stays open");
    }

    #[test]
    fn the_kind_and_the_severity_follow_the_source() {
        let record = |id: &str, entry: &Value, more: &Value| {
            let mut record =
                json!({ "id": id, "modified": "", "affected": [package("a", "crates.io", entry)] });
            let more = more.as_object().expect("an object").clone();
            record.as_object_mut().expect("an object").extend(more);
            read(Language::Rust, &record)
        };
        let versions = json!({ "versions": ["1.0.0"] });
        let malware = record("MAL-1", &versions, &json!({}));
        assert_eq!(
            (malware.kind, malware.severity),
            (Kind::Malware, Some(Severity::Critical))
        );
        let notice = json!({ "versions": ["1.0.0"], "database_specific": { "informational": "unmaintained" } });
        assert_eq!(record("RUSTSEC-1", &notice, &json!({})).kind, Kind::Notice);
        let vector = json!({ "severity": [{ "type": "CVSS_V3", "score": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H" }] });
        assert_eq!(
            record("RUSTSEC-2", &versions, &vector).severity,
            Some(Severity::Critical)
        );
        assert_eq!(record("RUSTSEC-3", &versions, &json!({})).severity, None);
        let withdrawn = record(
            "RUSTSEC-4",
            &versions,
            &json!({ "withdrawn": "2026-01-01T00:00:00Z" }),
        );
        assert!(withdrawn.affected.is_empty());
    }

    #[test]
    fn a_field_that_is_null_is_a_field_that_is_not_there() {
        let record = json!({
            "id": "GHSA-1", "modified": "", "aliases": null, "summary": null, "severity": null,
            "affected": null, "database_specific": null, "withdrawn": null,
        });
        assert!(read(Language::Npm, &record).affected.is_empty());
    }

    #[test]
    fn an_event_nobody_knows_makes_the_range_unknown() {
        let entry = json!({ "ranges": [{ "type": "SEMVER", "events": [{"introduced": "0"}, {"paused": "2.0.0"}] }] });
        let record =
            json!({ "id": "GHSA-1", "modified": "", "affected": [package("a", "npm", &entry)] });
        let read = read(Language::Npm, &record);
        let version = Version::read(Language::Npm, "1.0.0").expect("a version");
        let range = &read.affected[0].versions.ranges[0];
        assert_eq!(within(Language::Npm, &version, range), Within::Unknown);
    }
}
