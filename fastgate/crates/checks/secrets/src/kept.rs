//! The last answer per checkout. Only the fields a view needs go to disk.

use crate::{Finding, Place, Report, Unknown, Verdict};
use fastgate_base::fs::{atomic, regular};
use fastgate_store::{Area, Home, ProjectId};
use fastgate_workspace::config::{Level, Sure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const LIMIT: usize = 200;
const MAX_BYTES: usize = 2 << 20;
const UNREAD: &str = "the last check for leaked keys could not be read";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub project: String,
    pub root: PathBuf,
    pub at_ms: u64,
    pub report: Summary,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub verdict: Verdict,
    pub level: Level,
    pub findings: Vec<KeptFinding>,
    pub more: usize,
    pub less_sure: usize,
    pub excluded: usize,
    pub binary: usize,
    pub large: usize,
    #[serde(default)]
    pub left_out: usize,
    #[serde(default)]
    pub closed: usize,
    pub unknown: Option<Unknown>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptFinding {
    pub path: String,
    pub line: Option<u32>,
    pub rule: String,
    pub sure: Sure,
    pub place: Place,
    pub reason: Option<String>,
    pub until: Option<String>,
}

impl From<&Report> for Summary {
    fn from(report: &Report) -> Self {
        let keep = |f: &Finding| KeptFinding {
            path: f.path.clone(),
            line: f.line,
            rule: f.rule.clone(),
            sure: f.sure,
            place: f.place.clone(),
            reason: None,
            until: None,
        };
        let accepted = report.accepted.iter().map(|a| KeptFinding {
            reason: Some(a.reason.clone()),
            until: a.until.clone(),
            ..keep(&a.finding)
        });
        let open = report.findings.iter().map(keep);
        let total = report.findings.len() + report.accepted.len();
        Self {
            verdict: report.verdict,
            level: report.level,
            findings: open.chain(accepted).take(LIMIT).collect(),
            more: total.saturating_sub(LIMIT),
            less_sure: report.less_sure.len(),
            excluded: report.excluded,
            binary: report.binary.len(),
            large: report.large.len(),
            left_out: report.left_out.len(),
            closed: report.closed.len(),
            unknown: report.unknown.clone(),
        }
    }
}

fn name(root: &Path) -> String {
    let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
    format!("{}.json", fastgate_base::hex::encode(digest))
}

/// A gate already has its answer. Failure to keep a copy never changes it.
pub fn note(home: &Home, root: &Path, project_id: &str, report: &Report, now_ms: u64) {
    if report.level == Level::Off {
        return forget(home, root, project_id);
    }
    let Ok(id) = ProjectId::explicit(project_id) else {
        return;
    };
    let Ok((dir, _)) = home.project_dir(Area::Secrets, &id) else {
        return;
    };
    let mut kept = Kept {
        project: project_id.to_owned(),
        root: root.to_owned(),
        at_ms: now_ms,
        report: Summary::from(report),
    };
    let Ok(mut bytes) = serde_json::to_vec(&kept) else {
        return;
    };
    if bytes.len() > MAX_BYTES {
        kept.report.more += kept.report.findings.len();
        kept.report.findings.clear();
        if kept.report.verdict == Verdict::Passed {
            kept.report.verdict = Verdict::Unknown;
        }
        kept.report.unknown = Some(Unknown {
            why: "the answer was too large to keep".into(),
            way_out: "run fastgate secrets in the checkout to see it".into(),
        });
        let Ok(small) = serde_json::to_vec(&kept) else {
            return;
        };
        bytes = small;
    }
    let _ = atomic::write_unflushed(&dir.join(name(root)), &bytes);
}

/// An off gate must not leave the checkout's previous answer in the view.
pub fn forget(home: &Home, root: &Path, project_id: &str) {
    let area = home.path(Area::Secrets);
    if regular::open_plain_dir(&area).is_err() {
        return;
    }
    let Ok(id) = ProjectId::explicit(project_id) else {
        return;
    };
    let dir = area.join(id.folder_name());
    if regular::open_plain_dir(&dir).is_ok() {
        let _ = fs::remove_file(dir.join(name(root)));
    }
}

/// The newest checks first. A view never changes the store, even for a missing checkout.
pub fn read(home: &Home) -> Result<Vec<Kept>, String> {
    let area = home.path(Area::Secrets);
    if let Err(e) = regular::open_plain_dir(&area) {
        return match e.kind() {
            ErrorKind::NotFound => Ok(Vec::new()),
            _ => Err(UNREAD.into()),
        };
    }
    let mut all: Vec<Kept> = Vec::new();
    let projects = home.projects_in(Area::Secrets).map_err(|_| UNREAD)?;
    for id in projects {
        let dir = area.join(id.folder_name());
        regular::open_plain_dir(&dir).map_err(|_| UNREAD)?;
        for entry in fs::read_dir(dir).map_err(|_| UNREAD)? {
            let path = entry.map_err(|_| UNREAD)?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                all.extend(one(&path, &id)?);
            }
        }
    }
    all.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.root.cmp(&b.root)));
    Ok(all)
}

fn one(path: &Path, id: &ProjectId) -> Result<Option<Kept>, String> {
    let Some(bytes) = regular::read(path, MAX_BYTES).map_err(|_| UNREAD)? else {
        return Ok(None);
    };
    let kept: Kept = serde_json::from_slice(&bytes).map_err(|_| UNREAD)?;
    let file = path.file_name().and_then(|s| s.to_str());
    if kept.project != id.as_str() || file != Some(name(&kept.root).as_str()) {
        return Err(UNREAD.into());
    }
    if kept.report.level == Level::Off {
        return Ok(None);
    }
    let incomplete = kept.report.verdict == Verdict::Unknown || kept.report.closed > 0;
    if incomplete && kept.report.unknown.is_none() {
        return Err(UNREAD.into());
    }
    match fs::metadata(&kept.root) {
        Ok(meta) => Ok(meta.is_dir().then_some(kept)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(UNREAD.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(key: &str) -> Report {
        let value = serde_json::json!({
            "rule": "example", "what": key, "path": "file", "line": 7,
            "sure": "high", "fingerprint": "a".repeat(64), "place": {"in": "files"},
            "match": {"value": key, "full": key}, "context": key
        });
        let finding: Finding = serde_json::from_value(value).unwrap();
        let mut findings = vec![finding; LIMIT + 3];
        findings[0].line = None;
        findings[0].fingerprint = None;
        findings[1].path.clear();
        findings[1].place = Place::Message {
            id: "1a2b3c4d".into(),
            pushed: true,
        };
        Report {
            level: Level::Hint,
            sure: Sure::High,
            verdict: Verdict::Passed,
            base: None,
            tool: None,
            findings,
            less_sure: Vec::new(),
            accepted: Vec::new(),
            excluded: 0,
            binary: vec!["picture.bin".into()],
            large: Vec::new(),
            left_out: vec!["unread.txt".into()],
            closed: Vec::new(),
            unknown: None,
        }
    }

    #[test]
    fn the_saved_summary_limits_findings_and_omits_sensitive_details() {
        let (dir, tree) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = Home::fixture(dir.path().join("home"));
        let key = format!("made-up-{}", "abc123".repeat(6));
        let report = report(&key);
        note(&home, tree.path(), "demo", &report, 1);
        let first = read(&home).unwrap();
        assert_eq!(first[0].report.binary, 1);
        assert_eq!(first[0].report.left_out, 1);
        assert_eq!(first[0].report.findings[0].line, None);
        assert_eq!(first[0].report.findings[1].line, Some(7));
        assert_eq!(first[0].report.findings[1].place, report.findings[1].place);
        assert_eq!(first[0].report.findings.len(), LIMIT);
        assert_eq!(first[0].report.more, 3);
        let id = ProjectId::explicit("demo").unwrap();
        let folder = home.path(Area::Secrets).join(id.folder_name());
        for entry in fs::read_dir(folder).unwrap() {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!text.contains(&key));
            assert!(!text.contains("fingerprint"));
            assert!(!text.contains(&report.binary[0]));
            assert!(!text.contains(&report.left_out[0]));
        }
    }

    #[test]
    fn an_older_summary_has_no_names_left_out() {
        let mut old = serde_json::to_value(Summary::from(&report(""))).unwrap();
        old.as_object_mut().unwrap().remove("left_out");
        assert_eq!(serde_json::from_value::<Summary>(old).unwrap().left_out, 0);
    }

    #[test]
    fn each_checkout_keeps_only_its_last_answer() {
        let (dir, tree) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = Home::fixture(dir.path().join("home"));
        let root = tree.path();
        let mut report = report("");
        note(&home, root, "demo", &report, 1);
        assert!(!read(&home).unwrap()[0].report.findings.is_empty());
        report.findings.clear();
        note(&home, root, "demo", &report, 2);
        let second = read(&home).unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].at_ms, 2);
        assert!(second[0].report.findings.is_empty());
        let other = tempfile::tempdir().unwrap();
        note(&home, other.path(), "demo", &report, 3);
        assert_eq!(read(&home).unwrap().len(), 2);
        forget(&home, other.path(), "demo");
        assert_eq!(read(&home).unwrap(), second);
        drop(tree);
        assert!(read(&home).unwrap().is_empty());
    }
}
