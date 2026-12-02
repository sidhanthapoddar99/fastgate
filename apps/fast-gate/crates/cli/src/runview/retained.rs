//! Read settled run reports in publication order from the project's log directory.

use fast_gate_cache::maintenance::PRUNING_RUN_PREFIX;
use fast_gate_home::{Area, ProjectId};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const REPORT: &str = "report.json";
pub const LOG: &str = "run.log";
pub const LOCATION: &str = "location.json";

#[derive(Serialize, Deserialize)]
pub struct Location {
    pub report: PathBuf,
    pub log: PathBuf,
    pub run_id: String,
}

#[derive(Serialize)]
pub struct Saved {
    report_path: PathBuf,
    log_path: PathBuf,
    log_available: bool,
    report: Value,
}

impl Saved {
    pub fn text(&self) -> String {
        let id = self.report["run_id"].as_str().unwrap_or("unknown");
        let availability = if self.log_available {
            ""
        } else {
            " (unavailable)"
        };
        format!(
            "run {id}\nlog: {}{availability}\n{}",
            self.log_path.display(),
            crate::frame::events::report_text(&self.report)
        )
    }
}

pub fn directory(home: &Path, project: &ProjectId) -> PathBuf {
    Area::Runs
        .path(home)
        .join(project.folder_name())
        .join("logs")
}

pub fn last(
    directory: &Path,
    configured: Option<&Path>,
    worktree: &Path,
    failed: bool,
) -> io::Result<Option<Saved>> {
    let mut ready = candidates(directory)?;
    if let Some(configured) = configured.filter(|path| *path != directory) {
        ready.extend(candidates(configured)?);
    }
    ready.sort_unstable_by(|a, b| b.cmp(a));
    for (_, entry) in ready {
        let Some(mut saved) = read(&entry)? else {
            continue;
        };
        if saved.report["root"]
            .as_str()
            .map(Path::new)
            .is_some_and(|root| {
                root == worktree
                    || root
                        .canonicalize()
                        .is_ok_and(|canonical| canonical == worktree)
            })
            && (!failed || saved.report["exit_code"] == 1)
        {
            saved.log_available = log_available(&saved.log_path)?;
            return Ok(Some(saved));
        }
    }
    Ok(None)
}

fn candidates(directory: &Path) -> io::Result<Vec<(SystemTime, PathBuf)>> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut ready = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(PRUNING_RUN_PREFIX.as_bytes())
            || !entry.file_type()?.is_dir()
        {
            continue;
        }
        for name in [REPORT, LOCATION] {
            let path = entry.path().join(name);
            if let Some(metadata) = present(&path)? {
                ready.push((metadata.modified()?, path));
            }
        }
    }
    Ok(ready)
}

fn read(entry: &Path) -> io::Result<Option<Saved>> {
    let location: Option<Location> = if entry.ends_with(LOCATION) {
        let Some(value) = read_json(entry)? else {
            return Ok(None);
        };
        Some(serde_json::from_value(value).map_err(io::Error::other)?)
    } else {
        None
    };
    let report_path = location
        .as_ref()
        .map_or_else(|| entry.to_owned(), |l| l.report.clone());
    let Some(report) = read_json(&report_path)? else {
        return Ok(None);
    };
    if report["schema_version"] != super::super::frame::emit::SCHEMA_VERSION
        || report["command"] != "run"
        || !report["exit_code"].is_u64()
    {
        return Err(io::Error::other(format!(
            "unsupported run report at {}",
            report_path.display()
        )));
    }
    if location
        .as_ref()
        .is_some_and(|l| report["run_id"] != l.run_id)
    {
        // A later invocation can reuse an explicit log path.
        return Ok(None);
    }
    let log_path = location.map_or_else(|| entry.with_file_name(LOG), |l| l.log);
    Ok(Some(Saved {
        report_path,
        log_path,
        log_available: false,
        report,
    }))
}

fn present(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m)),
        Ok(_) => Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn log_available(path: &Path) -> io::Result<bool> {
    let Some(mut file) = open_regular(path)? else {
        return Ok(false);
    };
    Ok(file.read(&mut [0])? != 0)
}

fn read_json(path: &Path) -> io::Result<Option<Value>> {
    // Reports are pretty-printed at rest, so they need room beyond the wire format.
    const LIMIT: u64 = 16 << 20;
    let Some(file) = open_regular(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other(format!(
            "{} exceeds the report size limit",
            path.display()
        )));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| io::Error::other(format!("{}: {e}", path.display())))
}

fn open_regular(path: &Path) -> io::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(io::Error::other(format!("{}: {e}", path.display()))),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_hides_a_run_staged_for_removal() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["123-42", ".pruning-456-42"] {
            let run = temp.path().join(name);
            fs::create_dir(&run).unwrap();
            fs::write(run.join(REPORT), "{}").unwrap();
        }
        let ready = candidates(temp.path()).unwrap();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].1, temp.path().join("123-42").join(REPORT));
    }
}
