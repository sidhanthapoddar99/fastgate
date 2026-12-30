//! The last check for leaked keys in each checkout that has the check on.

use fastgate_secrets::kept::{Kept, KeptFinding};
use fastgate_workspace::config::Level;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecretChecks {
    pub checkouts: Vec<CheckedKeys>,
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckedKeys {
    pub project: String,
    pub root: String,
    pub at_ms: u64,
    pub fail: bool,
    pub findings: Vec<LeakedKey>,
    pub more: usize,
    pub less_sure: usize,
    pub excluded: usize,
    pub binary: usize,
    pub large: usize,
    #[serde(default)]
    pub left_out: usize,
    pub closed: usize,
    pub unknown: Option<KeyGap>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeakedKey {
    pub location: String,
    pub rule: String,
    pub sure: String,
    pub place: String,
    pub way_out: String,
    pub reason: Option<String>,
    pub until: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyGap {
    pub why: String,
    pub way_out: String,
}

impl From<Kept> for CheckedKeys {
    fn from(kept: Kept) -> Self {
        let report = kept.report;
        Self {
            project: kept.project,
            root: kept.root.display().to_string(),
            at_ms: kept.at_ms,
            fail: report.level == Level::Fail,
            findings: report.findings.into_iter().map(LeakedKey::from).collect(),
            more: report.more,
            less_sure: report.less_sure,
            excluded: report.excluded,
            binary: report.binary,
            large: report.large,
            left_out: report.left_out,
            closed: report.closed,
            unknown: report.unknown.map(|gap| KeyGap {
                why: gap.why,
                way_out: gap.way_out,
            }),
        }
    }
}

impl From<KeptFinding> for LeakedKey {
    fn from(finding: KeptFinding) -> Self {
        let (place, way_out) = finding.place.words();
        Self {
            location: finding.place.location(&finding.path, finding.line),
            rule: finding.rule,
            sure: finding.sure.word().into(),
            place,
            way_out: way_out.into(),
            reason: finding.reason,
            until: finding.until,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_secrets::kept::Summary;
    use fastgate_secrets::{Place, Verdict};
    use fastgate_workspace::config::Sure;

    #[test]
    fn status_counts_files_left_out_and_reads_older_checks_without_the_count() {
        let kept = Kept {
            project: "demo".into(),
            root: "demo".into(),
            at_ms: 1,
            report: Summary {
                verdict: Verdict::Passed,
                level: Level::Hint,
                findings: Vec::new(),
                more: 0,
                less_sure: 0,
                excluded: 0,
                binary: 0,
                large: 0,
                left_out: 2,
                closed: 0,
                unknown: None,
            },
        };
        let mut value = serde_json::to_value(CheckedKeys::from(kept)).unwrap();
        assert_eq!(value["left_out"], 2);
        value.as_object_mut().unwrap().remove("left_out");
        let older: CheckedKeys = serde_json::from_value(value).unwrap();
        assert_eq!(older.left_out, 0);
    }

    #[test]
    fn a_finding_keeps_its_places_location_and_advice() {
        let commit = Place::Commit {
            id: "1a2b3c4d".into(),
            pushed: false,
            gone: true,
        };
        let message = Place::Message {
            id: "1a2b3c4d".into(),
            pushed: true,
        };
        let cases = [
            (Place::Files, "config", None, "config"),
            (commit, "config", Some(3), "config:3"),
            (message, "", Some(3), "commit message:3"),
        ];
        for (place, path, line, location) in cases {
            let (label, action) = place.words();
            let shown = LeakedKey::from(KeptFinding {
                path: path.into(),
                line,
                rule: "example".into(),
                sure: Sure::High,
                place,
                reason: None,
                until: None,
            });
            assert_eq!(shown.location, location);
            assert_eq!(shown.place, label);
            assert_eq!(shown.way_out, action);
        }
    }
}
