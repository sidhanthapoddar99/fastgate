//! Read settled run reports in publication order from the project's log directory.

use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes};
use fastgate_store::{Area, ProjectId};
use fastgate_workspace::config::Loaded;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) const REPORT: &str = "report.json";
pub(crate) const LOG: &str = "run.log";
pub(crate) const LOCATION: &str = "location.json";

/// Reports are pretty-printed at rest, so they need room beyond the wire format.
pub(crate) const READ_LIMIT: usize = 16 << 20;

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
    /// The run's report as it was saved.
    pub(crate) fn report(&self) -> &Value {
        &self.report
    }

    /// The run's log, while it is kept.
    pub(crate) fn log(&self) -> Option<&Path> {
        self.log_available.then_some(&*self.log_path)
    }

    pub(crate) fn text(&self) -> String {
        let internal = self.report["run_id"].as_str().unwrap_or("unknown");
        let id = self.report["short_id"].as_str().map_or_else(
            || internal.to_owned(),
            |short| format!("{internal}, ID {short}"),
        );
        let version = self.report["fastgate"].as_str();
        let version = version.map_or_else(String::new, |v| format!(", fastgate {v}"));
        let command = self.report["command"].as_str().unwrap_or("run");
        let availability = if self.log_available {
            ""
        } else {
            " (unavailable)"
        };
        format!(
            "{command} {id}{version}\nlog: {}{availability}\n{}",
            self.log_path.display(),
            // A gate's report holds its own text.
            self.report["text"].as_str().map_or_else(
                || crate::frame::events::report_text(&self.report),
                str::to_owned
            )
        )
    }
}

pub(crate) fn directory(home: &Path, project: &ProjectId) -> PathBuf {
    Area::Logs
        .path(home)
        .join(project.folder_name())
        .join("logs")
}

/// Where one checkout keeps its retained runs: the home's log folder for its project, and the
/// folder `log.dir` names.
pub(crate) struct History {
    pub root: PathBuf,
    pub directory: PathBuf,
    configured: Option<PathBuf>,
}

/// An old envelope can identify a checkout and run, but its contents cannot be rendered.
pub(crate) enum Lookup {
    Current(Saved),
    Older,
    Missing,
}

pub(crate) const OLDER: &str =
    "An older fastgate made this run. Use `fastgate run` again to keep a current report.";

impl History {
    pub(crate) fn of(loaded: &Loaded) -> Result<Self, Failure> {
        let root = super::canonical_worktree(&loaded.root)?;
        let project = super::project_id(loaded)?;
        let home = fastgate_store::locate()?;
        Ok(Self {
            root,
            directory: directory(&home.path, &project),
            configured: loaded.config.log.dir.clone(),
        })
    }

    /// The newest run, or the newest failed one.
    pub(crate) fn last(&self, failed: bool) -> Result<Lookup, Failure> {
        self.read(last(self.directories(), &self.root, failed))
    }

    /// The run that one of `ids`, its internal and its short one, names.
    pub(crate) fn by_id(&self, ids: &[String]) -> Result<Lookup, Failure> {
        self.read(by_id(self.directories(), &self.root, ids))
    }

    fn directories(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(self.directory.as_path()).chain(self.configured.as_deref())
    }

    fn read(&self, found: io::Result<Lookup>) -> Result<Lookup, Failure> {
        found.map_err(|error| {
            Diagnostic::error(
                &codes::home::HOME_IO,
                format!("cannot read retained run history: {error}"),
            )
            .at(fastgate_diag::Location::file(&self.directory))
            .next("fastgate status")
            .into()
        })
    }
}

fn last(
    directories: impl IntoIterator<Item = impl AsRef<Path>>,
    worktree: &Path,
    failed: bool,
) -> io::Result<Lookup> {
    newest(directories, worktree, |report| {
        !failed || (!older(report) && report["exit_code"] == 1)
    })
}

pub(crate) fn saved(report: &Path) -> io::Result<Lookup> {
    read(report)?.map_or(Ok(Lookup::Missing), finish)
}

fn older(report: &Value) -> bool {
    report["schema_version"] == 1
}

fn finish(mut saved: Saved) -> io::Result<Lookup> {
    if older(&saved.report) {
        return Ok(Lookup::Older);
    }
    saved.log_available = log_available(&saved.log_path)?;
    Ok(Lookup::Current(saved))
}

/// The retained run of this worktree named by an internal or short ID.
fn by_id(
    directories: impl IntoIterator<Item = impl AsRef<Path>>,
    worktree: &Path,
    ids: &[String],
) -> io::Result<Lookup> {
    newest(directories, worktree, |report| {
        let named = [&report["run_id"], &report["short_id"]];
        ids.iter().any(|id| named.iter().any(|name| *name == id))
    })
}

/// Route by checkout and ID before deciding whether this report is still readable.
fn newest(
    directories: impl IntoIterator<Item = impl AsRef<Path>>,
    worktree: &Path,
    keep: impl Fn(&Value) -> bool,
) -> io::Result<Lookup> {
    let mut ready = Vec::new();
    for directory in directories {
        ready.extend(candidates(directory.as_ref())?);
    }
    ready.sort_unstable_by(|a, b| b.cmp(a));
    for (_, entry) in ready {
        let Some(saved) = read(&entry)? else {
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
            && keep(&saved.report)
        {
            return finish(saved);
        }
    }
    Ok(Lookup::Missing)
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
        if !entry.file_type()?.is_dir() {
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
    if !older(&report)
        && (report["schema_version"] != super::super::frame::emit::SCHEMA_VERSION
            || !(report["command"] == "run" || report["command"] == "gate")
            || !report["exit_code"].is_u64())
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
    let Some(file) = open_regular(path)? else {
        return Ok(None);
    };
    let Some(bytes) = crate::frame::emit::read_at_most(file, READ_LIMIT)? else {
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
            let Lookup::Current(found) = last([temp.path()], temp.path(), false).unwrap() else {
                panic!("lost the intact report")
            };
            assert_eq!(found.report["run_id"], "1-1");
        }
    }
}
