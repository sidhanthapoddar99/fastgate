//! Read settled run reports in publication order from the project's log directory.

use fastgate_cache::maintenance::PRUNING_RUN_PREFIX;
use fastgate_store::{Area, ProjectId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) const REPORT: &str = "report.json";
pub(crate) const LOG: &str = "run.log";
pub(crate) const LOCATION: &str = "location.json";

#[derive(Serialize, Deserialize)]
pub(crate) struct Location {
    pub report: PathBuf,
    pub log: PathBuf,
    pub run_id: String,
}

#[derive(Serialize)]
pub(crate) struct Saved {
    report_path: PathBuf,
    log_path: PathBuf,
    log_available: bool,
    report: Value,
}

impl Saved {
    pub(crate) fn text(&self) -> String {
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

pub(crate) fn directory(home: &Path, project: &ProjectId, area: Area) -> PathBuf {
    area.path(home).join(project.folder_name()).join("logs")
}

pub(crate) fn last(
    directories: impl IntoIterator<Item = impl AsRef<Path>>,
    worktree: &Path,
    failed: bool,
) -> io::Result<Option<Saved>> {
    let mut ready = Vec::new();
    for directory in directories {
        ready.extend(candidates(directory.as_ref())?);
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
    const LIMIT: usize = 16 << 20;
    let Some(file) = open_regular(path)? else {
        return Ok(None);
    };
    let Some(bytes) = crate::frame::emit::read_at_most(file, LIMIT)? else {
        return Err(io::Error::other(format!(
            "{} exceeds the report size limit",
            path.display()
        )));
    };
    // A finished run leaves whole JSON. Anything else is what a power cut left of it, so that run
    // has no report, and the runs before it still have theirs.
    Ok(serde_json::from_slice(&bytes).ok())
}

fn open_regular(path: &Path) -> io::Result<Option<File>> {
    fastgate_base::fs::regular::open(path)
        .map_err(|why| io::Error::other(format!("{}: {why:?}", path.display())))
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

    #[test]
    fn a_report_a_power_cut_tore_hides_only_its_own_run() {
        let temp = tempfile::tempdir().unwrap();
        let report = serde_json::to_vec(&serde_json::json!({
            "schema_version": crate::frame::emit::SCHEMA_VERSION,
            "command": "run",
            "run_id": "1-1",
            "root": temp.path(),
            "exit_code": 0,
        }))
        .unwrap();
        let write = |name: &str, bytes: &[u8], age: u64| {
            let run = temp.path().join(name);
            fs::create_dir_all(&run).unwrap();
            fs::write(run.join(REPORT), bytes).unwrap();
            fs::File::options()
                .write(true)
                .open(run.join(REPORT))
                .unwrap()
                .set_modified(SystemTime::now() - std::time::Duration::from_secs(age))
                .unwrap();
        };
        write("1-1", &report, 60);
        for torn in [&report[..0], &report[..report.len() / 2], &[0; 40]] {
            write("2-1", torn, 0);
            let found = last([temp.path()], temp.path(), false).unwrap().unwrap();
            assert_eq!(found.report["run_id"], "1-1");
        }
    }
}
