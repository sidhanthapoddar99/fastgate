//! The run's log: `run.log`, the readable progress and results written as they happen, so
//! `tail -f` or another agent can follow the run, and `report.json`, the document `--json`
//! prints, written beside it at the end. Each run gets a folder of its own, named by its ID, made
//! new and private, so no other run's file is ever written through it.

use crate::frame::emit::Printed;
use crate::frame::render;
use crate::runview::retained::{LOCATION, LOG, Location, REPORT};
use crate::runview::rows;
use fastgate_diag::{Diagnostic, codes::home as code};
use fastgate_store::logs::{Activity, TextLog, destination};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::Write;

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where one run's log and report go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    log: PathBuf,
    report: PathBuf,
    /// A folder to make new for this run, when the place is the configured one.
    claim: Option<PathBuf>,
    history: Option<History>,
    root: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct History {
    worktree: PathBuf,
    id: String,
    index: Option<PathBuf>,
}

impl Place {
    /// `run.log` and `report.json` in a new folder named by the run's ID inside `dir`.
    pub(crate) fn in_folder(dir: &Path, run_id: &str) -> Self {
        let folder = dir.join(run_id);
        Self {
            log: folder.join(LOG),
            report: folder.join(REPORT),
            claim: Some(folder),
            history: None,
            root: None,
        }
    }

    /// The file `--log` names, with the report beside it: `.report.json` in place of its
    /// extension.
    pub(crate) fn named(log: &Path) -> Self {
        Self {
            log: log.to_owned(),
            report: log.with_extension("report.json"),
            claim: None,
            history: None,
            root: None,
        }
    }

    pub(crate) fn history(mut self, worktree: &Path, id: &str, index: Option<PathBuf>) -> Self {
        self.history = Some(History {
            worktree: worktree.to_owned(),
            id: id.to_owned(),
            index,
        });
        self
    }

    pub(crate) fn managed(mut self, root: PathBuf) -> Self {
        self.root = Some(root);
        self
    }

    pub(crate) fn report(&self) -> &Path {
        &self.report
    }
}

/// The open log.
#[derive(Debug)]
pub(super) struct LogFile {
    file: TextLog,
    place: Place,
    _activity: Option<Activity>,
}

impl LogFile {
    /// Create a progress log, replacing an old named log with a fresh inode when requested.
    pub(super) fn open(place: Place) -> Result<Self, String> {
        let fault = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
        let activity = place
            .root
            .as_deref()
            .map(Activity::start)
            .transpose()
            .map_err(|e| fault(&place.log, e))?;
        let parent = place
            .claim
            .as_ref()
            .unwrap_or(&place.log)
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if let Some(root) = &place.root {
            destination(root, parent, true).map_err(|e| fault(parent, e))?;
        }
        let _written = fastgate_store::entry_dir(parent).map_err(|d| d.cause)?;
        let file = if let Some(folder) = &place.claim {
            fastgate_base::fs::claimed::Claimed::claim(folder)?;
            fastgate_store::logs::new_file(&place.log).map_err(|e| fault(&place.log, e))?
        } else {
            if fastgate_base::fs::regular::absent_or_regular(&place.log)
                .map_err(|e| format!("{} is not a plain log file: {e:?}", place.log.display()))?
            {
                // Replacement uses a fresh inode, preserving the content of any other hardlink.
                tempfile::NamedTempFile::new_in(parent)
                    .map_err(|e| fault(parent, e))?
                    .persist(&place.log)
                    .map_err(|e| fault(&place.log, e.error))?
            } else {
                fastgate_store::logs::new_file(&place.log).map_err(|e| fault(&place.log, e))?
            }
        };
        Ok(Self {
            file: TextLog::new(file),
            place,
            _activity: activity,
        })
    }

    pub(super) fn line(&mut self, text: &str) -> std::io::Result<()> {
        self.file.write_all(text.as_bytes())
    }

    /// Publish the report after the final log line so a reader sees a settled result.
    fn finish(self, doc: &Value) -> Result<Option<String>, String> {
        let mut text = report_text(doc);
        crate::runview::failure_output::write_log(&mut text, doc);
        self.publish(text, doc)
    }

    fn publish(mut self, mut text: String, doc: &Value) -> Result<Option<String>, String> {
        use std::fmt::Write as _;
        if let Some(source) = doc["reserve"]["source"].as_str() {
            let _ = writeln!(text, "Reserve  {source}");
        }
        let _ = writeln!(text, "report: {}", self.place.report.display());
        self.line(&text)
            .map_err(|e| format!("{}: {e}", self.place.log.display()))?;
        if let Some(root) = &self.place.root {
            destination(root, &self.place.report, false).map_err(|error| error.to_string())?;
        }
        let saved = report_for_disk(doc);
        let mut size = 0;
        fastgate_base::fs::atomic::write_unflushed_with(&self.place.report, |file| {
            // JSON comes in pieces of a few bytes, and each would be a call of its own.
            let mut pieces = std::io::BufWriter::new(file);
            serde_json::to_writer_pretty(&mut pieces, saved.as_ref())
                .map_err(std::io::Error::other)?;
            pieces.flush()?;
            size = pieces.get_ref().metadata()?.len();
            Ok(())
        })
        .map_err(|d| d.cause)?;
        fastgate_store::logs::wrote(size);
        let unlisted = self.index(doc).err();
        if unlisted.is_none()
            && let Some(history) = &self.place.history
            && let Some(folder) = history.index.as_ref().or(self.place.claim.as_ref())
            && let Some(directory) = folder.parent()
        {
            fastgate_store::logs::started::reported(directory, &history.worktree);
        }
        Ok(unlisted)
    }

    fn index(&self, doc: &Value) -> Result<(), String> {
        let Some(folder) = self.place.history.as_ref().and_then(|h| h.index.as_ref()) else {
            return Ok(());
        };
        let absolute = |path: &Path| std::path::absolute(path).map_err(|e| e.to_string());
        let location = Location {
            log: absolute(&self.place.log)?,
            report: absolute(&self.place.report)?,
            run_id: doc["run_id"]
                .as_str()
                .ok_or("the report has no run ID")?
                .to_owned(),
        };
        let bytes = serde_json::to_vec(&location).map_err(|e| e.to_string())?;
        let parent = folder.parent().ok_or("the history folder has no parent")?;
        if let Some(root) = &self.place.root {
            destination(root, parent, true).map_err(|error| error.to_string())?;
        }
        let _written = fastgate_store::entry_dir(parent).map_err(|d| d.cause)?;
        fastgate_base::fs::claimed::Claimed::claim(folder)?;
        fastgate_base::fs::atomic::write_unflushed(&folder.join(LOCATION), &bytes)
            .map_err(|d| d.cause)?;
        fastgate_store::logs::wrote(bytes.len() as u64);
        Ok(())
    }
}

/// Keeps the settled `doc` with `text` as its log, for a command that wrote no log while it ran.
/// Returns the log's path.
pub(crate) fn save(place: Place, text: String, doc: &Value) -> Result<String, String> {
    let path = place.log.display().to_string();
    match LogFile::open(place)?.publish(text, doc)? {
        None => Ok(path),
        Some(why) => Err(why),
    }
}

/// One log line, stamped with the time since the run started: `+12.3s text`.
pub(super) fn stamped(since: Duration, text: &str) -> String {
    let text = crate::runview::verdict::single_line(text);
    format!("+{:.1}s {text}\n", since.as_secs_f64())
}

/// The whole result as text: the verdict, each target, every failure with no cap, and `next`.
pub(crate) fn report_text(doc: &Value) -> String {
    let mut out = String::from("--- report ---\n");
    let v = &doc["verdict"];
    out.push_str(&format!(
        "verdict: {} {} · {}\n",
        v["state"].as_str().unwrap_or("could_not_run"),
        v["reason"].as_str().unwrap_or_default(),
        super::agent::busy_text(doc),
    ));
    if let Some(wait) = crate::runview::costs::queue_wait_line(doc) {
        out.push_str(&wait);
        out.push('\n');
    }
    for t in rows(doc, "targets") {
        out.push_str(&target_text(t));
        failed_part_logs(&mut out, t);
    }
    let failures = crate::runview::failures::from_document(doc);
    out.push_str(&crate::runview::failures::text(&failures, usize::MAX).0);
    let causes = crate::runview::faults::Causes::of(doc);
    let mut steps = BTreeSet::new();
    for d in rows(doc, "diagnostics") {
        let cause = causes.say(d["cause"].as_str().unwrap_or_default());
        // A step that failed says once for all its targets that they did not run.
        if matches!(cause, Cow::Owned(_)) && !steps.insert(cause.clone()) {
            continue;
        }
        out.push_str(&format!(
            "{} {}: {cause}\n",
            d["severity"].as_str().unwrap_or_default(),
            d["code"].as_str().unwrap_or_default(),
        ));
        for note in crate::runview::faults::notes(d) {
            out.push_str(&note);
            out.push('\n');
        }
    }
    if let Some(line) = doc["only_when_asked"]["line"].as_str() {
        out.push_str(line);
        out.push('\n');
    }
    if let Some(line) = doc["vulnerabilities"]["line"].as_str() {
        out.push_str(line);
        out.push('\n');
    }
    if doc["next_action"].is_object() {
        out.push_str(&super::agent::next_line(doc));
        out.push('\n');
    }
    out
}

fn failed_part_logs(out: &mut String, target: &Value) {
    use std::fmt::Write as _;
    for part in rows(target, "parts") {
        if matches!(
            part["status"].as_str(),
            Some("failed" | "not_run" | "unjudged" | "stopped")
        ) && let Some(path) = part["log"].as_str()
        {
            let path = crate::runview::verdict::single_line(path);
            let _ = writeln!(out, "  part log: {path}");
        }
    }
}

/// `check unit failed · 3 cases, 2 passed, 1 failed, 0 not run · 0.2s · log <path>`, with no
/// counts or log named when the target has none.
fn target_text(t: &Value) -> String {
    let c = &t["cases"];
    let cases = if c.is_object() {
        format!(
            "{} cases, {} passed, {} failed, {} not run{}",
            c["selected"],
            c["passed"],
            c["failed"],
            c["not_run"],
            crate::runview::overlap::text(c)
                .map(|said| format!(", {said}"))
                .unwrap_or_default()
        )
    } else {
        "no case counts".to_owned()
    };
    let origin = t["reused"]["origin"].as_str();
    let cached = origin
        .map(|origin| format!("reused from {origin}"))
        .or_else(|| crate::runview::cached::text([t]))
        .map(|said| format!(", {said}"))
        .unwrap_or_default();
    let log = t["log"]
        .as_str()
        .map(|path| format!(" · log {path}"))
        .unwrap_or_default();
    format!(
        "check {} {} · {cases}{cached} · {:.1}s · {}{log}\n",
        t["name"].as_str().unwrap_or_default(),
        t["status"].as_str().unwrap_or_default(),
        t["wall_ms"].as_f64().unwrap_or(0.0) / 1000.0,
        super::agent::busy_text(t),
    )
}

/// Names the open log and its report before rendering the final output.
pub(super) fn describe(
    log: Option<&LogFile>,
    fault: Option<&str>,
    doc: &mut Value,
    printed: &mut Printed,
    json: bool,
) -> Option<String> {
    doc["log"] = log.map_or(
        Value::Null,
        |log| json!({"path": log.place.log, "report": log.place.report}),
    );
    match (log, fault) {
        (Some(log), _) => {
            if let Some(history) = &log.place.history {
                if let Some(root) = history.worktree.to_str() {
                    doc["root"] = json!(root);
                }
                if doc["run_id"].is_null() {
                    doc["run_id"] = json!(history.id);
                }
            }
            Some(log.place.log.display().to_string())
        }
        (None, Some(why)) => {
            warn(
                doc,
                printed,
                json,
                format!("the run's log could not be kept: {why}"),
            );
            None
        }
        (None, None) => None,
    }
}

/// Only index a report after its final output has been attempted and its exit is settled.
pub(super) fn keep(log: Option<LogFile>, doc: &Value) {
    let Some(log) = log else { return };
    let cause = match log.finish(doc) {
        Ok(None) => return,
        Ok(Some(why)) => format!("the run could not be added to history: {why}"),
        Err(why) => format!("the run's log could not be kept: {why}"),
    };
    crate::frame::emit::write_diagnostic(&Diagnostic::warning(&code::HOME_IO, cause));
}

/// Matches `fastgate_analytics`'s 512 KiB limit on saved `report.json` files so insights keeps
/// reading them even when stage timelines are large.
const MAX_SAVED_REPORT_BYTES: usize = 512 << 10;

fn report_for_disk(doc: &Value) -> std::borrow::Cow<'_, Value> {
    if doc.get("stages").is_none() || fits_pretty(doc, MAX_SAVED_REPORT_BYTES) {
        return std::borrow::Cow::Borrowed(doc);
    }
    let mut trimmed = doc.clone();
    if let Some(fields) = trimmed.as_object_mut() {
        fields.remove("stages");
        fields.insert("stages_omitted".into(), json!(true));
    }
    if !fits_pretty(&trimmed, MAX_SAVED_REPORT_BYTES)
        && let Some(fields) = trimmed.as_object_mut()
    {
        fields.remove("stages_omitted");
    }
    std::borrow::Cow::Owned(trimmed)
}

fn fits_pretty(doc: &Value, max_bytes: usize) -> bool {
    crate::frame::emit::bounded_json_len(doc, max_bytes + 2).is_ok()
}

pub(super) fn warn(doc: &mut Value, printed: &mut Printed, json: bool, cause: String) {
    let warning = Diagnostic::warning(&code::HOME_IO, cause);
    if let Some(diagnostics) = doc["diagnostics"].as_array_mut() {
        diagnostics.push(json!(render::json(&warning)));
    }
    if !json {
        printed.stderr.push_str(&render::text(&warning));
    }
}

#[cfg(test)]
mod tests {
    use super::report_text;
    use serde_json::json;

    /// The log and `fastgate last` keep each diagnostic's notes, such as the cause a failed
    /// template build wrote, not only its headline.
    #[test]
    fn the_report_keeps_each_diagnostics_notes() {
        let doc = json!({
            "verdict": {"state": "could_not_run", "reason": "`sh m.sh` failed for schema app"},
            "diagnostics": [{
                "severity": "error", "code": "FG7007",
                "cause": "`sh m.sh` failed for schema app",
                "notes": ["its log is /h/fgt_a.log", "ERROR:  permission denied"],
            }],
        });
        let text = report_text(&doc);
        assert!(
            text.contains(
                "error FG7007: `sh m.sh` failed for schema app\n  = note: its log is /h/fgt_a.log\n  = note: ERROR:  permission denied\n"
            ),
            "{text}"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod calls {
    use super::{LogFile, Place};
    use serde_json::json;

    #[test]
    fn a_report_goes_to_its_file_in_few_calls() {
        let calls = || {
            let own = std::fs::read_to_string("/proc/thread-self/io").ok()?;
            let writes = own.lines().find_map(|line| line.strip_prefix("syscw: "))?;
            writes.parse::<u64>().ok()
        };
        let Some(before) = calls() else {
            return; // This kernel does not count them.
        };
        let dir = tempfile::tempdir().expect("temp");
        let place = Place::named(&dir.path().join("run.log"));
        let report = place.report().to_owned();
        let targets: Vec<_> = (0..200)
            .map(|at| json!({ "name": format!("t{at}") }))
            .collect();
        let doc = json!({ "run_id": "one", "targets": targets });
        let log = LogFile::open(place).expect("a log");
        log.publish(String::new(), &doc).expect("published");
        let made = calls().expect("counted") - before;
        assert!(made < 20, "{made} calls");
        let written = std::fs::read(report).expect("a report");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&written).expect("JSON"),
            doc
        );
    }
}
