//! Output lengths from project-owned logs and verified, bounded run reports.

use fastgate_base::forbidden;
use fastgate_base::fs::regular;
use fastgate_store::timings::insights::Run;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Component, Path, PathBuf},
    time::Instant,
};

/// Log lengths require only metadata. Capture transcripts are limited to recent small reports.
const MAX_REPORT_READS: usize = 12;
// A saved document also contains the verdict fields above the 256 KiB capture.
const MAX_REPORT_BYTES: usize = 512 << 10;
const MAX_LOG_STATS: usize = 512;

pub(super) struct Reports<'a> {
    root: &'a Path,
    historical: Option<&'a Path>,
    deadline: Instant,
    stats: usize,
    reports: BTreeMap<String, Option<Vec<CapturedCase>>>,
}

#[derive(Deserialize)]
struct Report {
    schema_version: u32,
    command: String,
    run_id: String,
    failure_output: Option<Output>,
}

#[derive(Deserialize)]
struct Output {
    cases: Vec<CapturedCase>,
}

#[derive(Deserialize)]
struct CapturedCase {
    target: String,
    case: String,
    text: String,
}

impl<'a> Reports<'a> {
    pub(super) fn new(root: &'a Path, deadline: Instant) -> Self {
        Self {
            root,
            historical: None,
            deadline,
            stats: 0,
            reports: BTreeMap::new(),
        }
    }

    pub(super) fn historical(mut self, root: &'a Path) -> Self {
        self.historical = Some(root);
        self
    }

    pub(super) fn target_bytes(&mut self, target: &str, run: &Run) -> Option<u64> {
        if self.stats >= MAX_LOG_STATS || Instant::now() >= self.deadline {
            return None;
        }
        self.stats += 1;
        let log = Path::new(run.log.as_deref()?);
        [Some(self.root), self.historical]
            .into_iter()
            .flatten()
            .find_map(|root| {
                invocation(root, target, run, log)?;
                scoped_file(root, log)
            })?
            .metadata()
            .ok()
            .map(|meta| meta.len())
    }

    pub(super) fn case_bytes(&mut self, target: &str, runs: &[Run]) -> BTreeMap<String, Vec<u64>> {
        let mut logs = BTreeMap::<String, Vec<u64>>::new();
        let mut seen = BTreeSet::new();
        for run in runs {
            let parent = run
                .log
                .as_deref()
                .map(Path::new)
                .and_then(|log| {
                    invocation(self.root, target, run, log)
                        .or_else(|| invocation(self.historical?, target, run, log))
                })
                .unwrap_or(&run.id);
            if !seen.insert(parent) {
                continue;
            }
            if self.reports.len() < MAX_REPORT_READS && Instant::now() < self.deadline {
                self.reports.entry(parent.to_owned()).or_insert_with(|| {
                    read_report(self.root, parent).or_else(|| read_report(self.historical?, parent))
                });
            }
            let Some(Some(entries)) = self.reports.get(parent) else {
                continue;
            };
            let mut measured = BTreeMap::<&str, u64>::new();
            for case in entries.iter().filter(|case| case.target == target) {
                // A transcript may be clipped, so its byte length is a measured lower bound.
                let bytes = u64::try_from(case.text.len()).unwrap_or(u64::MAX);
                let value = measured.entry(&case.case).or_default();
                *value = (*value).max(bytes);
            }
            for (case, bytes) in measured {
                logs.entry(case.to_owned()).or_default().push(bytes);
            }
        }
        logs
    }
}

/// Exact timing rows can refer to a log under their parent invocation rather than
/// their own run ID. Verify the same-project route, exact target and any leaf directory.
fn invocation<'a>(root: &Path, target: &str, run: &Run, log: &'a Path) -> Option<&'a str> {
    safe_run(&run.id)?;
    let mut parts = log.strip_prefix(root).ok()?.components();
    let Component::Normal(parent) = parts.next()? else {
        return None;
    };
    let mut count = parts.clone().count();
    if count == 2 {
        let Component::Normal(leaf) = parts.next()? else {
            return None;
        };
        let leaf = leaf.to_str()?;
        let job = format!("job-{}", run.id);
        let part = format!("part-{}-", run.id);
        if leaf != job
            && !leaf
                .strip_prefix(&part)
                .is_some_and(|name| !name.is_empty())
        {
            return None;
        }
        count -= 1;
    }
    let name = format!("{target}.log");
    if count != 1 || parts.next()? != Component::Normal(name.as_ref()) {
        return None;
    }
    safe_run(parent.to_str()?)
}

fn read_report(root: &Path, id: &str) -> Option<Vec<CapturedCase>> {
    let path = root.join("logs").join(safe_run(id)?).join("report.json");
    let file = scoped_file(root, &path)?;
    let bytes = regular::read_from(file, MAX_REPORT_BYTES).ok()?;
    let report: Report = serde_json::from_slice(&bytes).ok()?;
    if report.schema_version != 1 || report.run_id != id || report.command != "run" {
        return None;
    }
    Some(report.failure_output?.cases)
}

fn safe_run(id: &str) -> Option<&str> {
    fastgate_queue::RunId::new(id).ok()?;
    Some(id)
}

fn scoped_file(root: &Path, path: &Path) -> Option<File> {
    if forbidden(path)
        || path.strip_prefix(root).ok()?.as_os_str().is_empty()
        || !all_plain_directories(root, path.parent()?)
    {
        return None;
    }
    regular::open(path).ok().flatten()
}

fn all_plain_directories(root: &Path, parent: &Path) -> bool {
    let Some(relative) = parent.strip_prefix(root).ok() else {
        return false;
    };
    let mut checked = PathBuf::from(root);
    if !plain_directory(&checked) {
        return false;
    }
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return false;
        };
        checked.push(name);
        if !plain_directory(&checked) {
            return false;
        }
    }
    true
}

fn plain_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_can_measure_its_log_in_the_projects_invocation_folder() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("invocation/job-leaf/target.log");
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, b"1234").unwrap();
        let run = Run {
            id: "leaf".into(),
            wall_ms: 1,
            log: log.to_str().map(str::to_owned),
            tool: None,
        };
        let mut reports = Reports::new(
            dir.path(),
            Instant::now() + std::time::Duration::from_secs(1),
        );
        assert_eq!(reports.target_bytes("target", &run), Some(4));
        assert_eq!(reports.target_bytes("another", &run), None);
    }

    #[test]
    fn a_case_log_is_attributed_only_to_its_run_and_target() {
        let dir = tempfile::tempdir().unwrap();
        let run = Run {
            id: "r".into(),
            wall_ms: 1,
            log: None,
            tool: None,
        };
        let report = dir.path().join("logs/r");
        fs::create_dir_all(&report).unwrap();
        fs::write(
            report.join("report.json"),
            br#"{
            "schema_version": 1, "command": "run", "run_id": "r",
            "failure_output": {"cases": [
                {"target":"t", "case":"name", "text":"1234"},
                {"target":"another", "case":"name", "text":"12345678"}
            ]}
        }"#,
        )
        .unwrap();
        let mut reports = Reports::new(
            dir.path(),
            Instant::now() + std::time::Duration::from_secs(1),
        );
        assert_eq!(reports.case_bytes("t", &[run])["name"], [4]);
    }
}
