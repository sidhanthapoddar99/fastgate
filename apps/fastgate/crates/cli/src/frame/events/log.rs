//! The run's log: `run.log`, the readable progress and results written as they happen, so
//! `tail -f` or another agent can follow the run, and `report.json`, the document `--json`
//! prints, written beside it at the end. Each run gets a folder of its own, named by its ID, made
//! new and private, so no other run's file is ever written through it.

use crate::frame::emit::Printed;
use crate::runview::retained::{LOCATION, LOG, Location, REPORT};
use fastgate_diag::{Diagnostic, codes::home as code, render};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::Write;

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where one run's log and report go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    log: PathBuf,
    report: PathBuf,
    /// A folder to make new for this run, when the place is the configured one.
    claim: Option<PathBuf>,
    history: Option<History>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct History {
    worktree: PathBuf,
    id: String,
    index: Option<PathBuf>,
}

impl Place {
    /// `run.log` and `report.json` in a new folder named by the run's ID inside `dir`.
    pub fn in_folder(dir: &Path, run_id: &str) -> Self {
        let folder = dir.join(run_id);
        Self {
            log: folder.join(LOG),
            report: folder.join(REPORT),
            claim: Some(folder),
            history: None,
        }
    }

    /// The file `--log` names, with the report beside it: `.report.json` in place of its
    /// extension.
    pub fn named(log: &Path) -> Self {
        Self {
            log: log.to_owned(),
            report: log.with_extension("report.json"),
            claim: None,
            history: None,
        }
    }

    pub fn history(mut self, worktree: &Path, id: &str, index: Option<PathBuf>) -> Self {
        self.history = Some(History {
            worktree: worktree.to_owned(),
            id: id.to_owned(),
            index,
        });
        self
    }
}

/// The open log.
#[derive(Debug)]
pub struct LogFile {
    file: File,
    place: Place,
}

impl LogFile {
    /// Makes the run's folder, or the named file's folder, and opens the log. A named file that
    /// is already there is replaced, never followed through a link.
    pub fn open(place: Place) -> Result<Self, String> {
        let fault = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
        let mut options = OpenOptions::new();

        options.write(true);
        #[cfg(unix)]
        options.mode(0o600).custom_flags(libc_nofollow());
        #[cfg(windows)]
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        match &place.claim {
            Some(folder) => {
                if let Some(parent) = folder.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| fault(parent, e))?;
                }
                fastgate_run::folder::Folder::claim(folder)?;
                options.create_new(true);
            }
            None => {
                if let Some(parent) = place.log.parent().filter(|p| !p.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent).map_err(|e| fault(parent, e))?;
                }
                options.create(true).truncate(false);
            }
        }
        let file = options.open(&place.log).map_err(|e| fault(&place.log, e))?;
        let metadata = file.metadata().map_err(|e| fault(&place.log, e))?;
        if !metadata.is_file() || fastgate_store::file::is_link(&metadata) {
            return Err(format!("{} is not a plain log file", place.log.display()));
        }
        file.set_len(0).map_err(|e| fault(&place.log, e))?;
        Ok(Self { file, place })
    }

    pub fn line(&mut self, text: &str) -> std::io::Result<()> {
        self.file.write_all(text.as_bytes())
    }

    /// Publish the report after the final log line so a reader sees a settled result.
    fn finish(mut self, doc: &Value) -> Result<Option<String>, String> {
        use std::fmt::Write as _;
        let mut text = report_text(doc);
        crate::runview::failure_output::write_log(&mut text, doc);
        let _ = writeln!(text, "report: {}", self.place.report.display());
        self.line(&text)
            .map_err(|e| format!("{}: {e}", self.place.log.display()))?;
        let _written = fastgate_store::atomic::write_with(&self.place.report, |file| {
            serde_json::to_writer_pretty(file, doc).map_err(std::io::Error::other)
        })
        .map_err(|d| d.cause)?;
        Ok(self.index(doc).err())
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
        let _written = fastgate_store::entry_dir(parent).map_err(|d| d.cause)?;
        fastgate_run::folder::Folder::claim(folder)?;
        let _written =
            fastgate_store::atomic::write(&folder.join(LOCATION), &bytes).map_err(|d| d.cause)?;
        Ok(())
    }
}

/// `O_NOFOLLOW`, so a link at the log's name is refused rather than written through.
#[cfg(unix)]
fn libc_nofollow() -> i32 {
    i32::try_from((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits()).unwrap_or(0)
}

/// One log line, stamped with the time since the run started: `+12.3s text`.
pub fn stamped(since: Duration, text: &str) -> String {
    let text = crate::runview::verdict::single_line(text);
    format!("+{:.1}s {text}\n", since.as_secs_f64())
}

/// The whole result as text: the verdict, each target, every failure with no cap, and `next`.
pub fn report_text(doc: &Value) -> String {
    let mut out = String::from("--- report ---\n");
    let v = &doc["verdict"];
    out.push_str(&format!(
        "verdict: {} {} · {}\n",
        v["state"].as_str().unwrap_or("could_not_run"),
        v["reason"].as_str().unwrap_or_default(),
        super::agent::busy_text(doc, doc["width"].as_u64()),
    ));
    for t in doc["targets"].as_array().into_iter().flatten() {
        out.push_str(&target_text(t));
        failed_part_logs(&mut out, t);
    }
    let failures = crate::runview::failures::from_document(doc);
    out.push_str(&crate::runview::failures::text(&failures, usize::MAX).0);
    for d in doc["diagnostics"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "{} {}: {}\n",
            d["severity"].as_str().unwrap_or_default(),
            d["code"].as_str().unwrap_or_default(),
            d["cause"].as_str().unwrap_or_default()
        ));
    }
    if doc["next_action"].is_object() {
        out.push_str(&super::agent::next_line(doc));
        out.push('\n');
    }
    out
}

fn failed_part_logs(out: &mut String, target: &Value) {
    use std::fmt::Write as _;
    for part in target["parts"].as_array().into_iter().flatten() {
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

/// `target unit failed · 3 cases, 2 passed, 1 failed, 0 not run · 0.2s · log <path>`, with no
/// counts or log named when the target has none.
fn target_text(t: &Value) -> String {
    let c = &t["cases"];
    let cases = if c.is_object() {
        format!(
            "{} cases, {} passed, {} failed, {} not run",
            c["selected"], c["passed"], c["failed"], c["not_run"]
        )
    } else {
        "no case counts".to_owned()
    };
    let log = t["log"]
        .as_str()
        .map(|path| format!(" · log {path}"))
        .unwrap_or_default();
    format!(
        "target {} {} · {cases} · {:.1}s · {}{log}\n",
        t["name"].as_str().unwrap_or_default(),
        t["status"].as_str().unwrap_or_default(),
        t["wall_ms"].as_f64().unwrap_or(0.0) / 1000.0,
        super::agent::busy_text(t, None),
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

fn warn(doc: &mut Value, printed: &mut Printed, json: bool, cause: String) {
    let warning = Diagnostic::warning(&code::HOME_IO, cause);
    if let Some(diagnostics) = doc["diagnostics"].as_array_mut() {
        diagnostics.push(json!(render::json(&warning)));
    }
    if !json {
        printed.stderr.push_str(&render::text(&warning));
    }
}

/// The text mode names the log under the summary's `machine:` line, which names the run's
/// folder, so the failures after it keep their line cap; at the end when there is no such line.
pub(super) fn name_in_text(printed: &mut Printed, doc: &Value) {
    let Some(path) = doc["log"]["path"].as_str() else {
        return;
    };
    let line = format!("log: {path}\n");
    let out = &mut printed.stdout;
    let after_machine = out.find("\nmachine: ").and_then(|at| {
        let start = at + 1;
        out[start..].find('\n').map(|end| start + end + 1)
    });
    match after_machine {
        Some(at) => out.insert_str(at, &line),
        None => out.push_str(&line),
    }
}
