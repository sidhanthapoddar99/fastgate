//! What the broker holds: each server of this home, its containers, templates, copies and runs.
//! Reads only; nothing is started, changed or dropped.

use crate::docker;
use crate::ident;
use crate::lock::{self, Mode};
use crate::records;
use crate::server::{self, Record};
use fastgate_queue::{Store, TreeState};
use serde::Serialize;
use std::path::Path;
use std::time::SystemTime;

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub docker: bool,
    pub servers: Vec<ServerReport>,
    /// Containers labelled with this home that no server record names.
    pub stray_containers: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerReport {
    pub identity: String,
    pub image: Option<String>,
    /// Seconds since a run last used it.
    pub idle_seconds: Option<u64>,
    /// A run holds it now.
    pub in_use: bool,
    /// Why its record could not be read, such as one another fastgate wrote in another format.
    pub problem: Option<String>,
    pub shards: Vec<ShardReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShardReport {
    pub container: String,
    pub port: u16,
    pub running: bool,
    /// Why the shard could not be read, when it could not.
    pub unreachable: Option<String>,
    pub templates: Vec<DbReport>,
    /// Templates still being built, or left by a build that stopped: not yet usable.
    pub builds: Vec<DbReport>,
    pub copies: Vec<DbReport>,
    pub runs: Vec<RunReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DbReport {
    pub name: String,
    pub bytes: u64,
    /// The run a copy belongs to.
    pub run: Option<String>,
    /// Seconds since the database was made, when its folder could be read.
    pub age_seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    pub run: String,
    pub database: String,
    pub project_root: String,
    pub pid: u32,
    pub started_at: String,
    /// `live`, `retired` or `unknown`.
    pub state: &'static str,
}

/// The report for the home's `db/` folder at `db_dir`. Without Docker, it lists the records only.
pub fn report(db_dir: &Path, queue: Option<&Store>) -> fastgate_diag::Result<Report> {
    let containers = docker::available().and_then(|()| docker::list(&server::home_tag(db_dir)));
    let docker_ok = containers.is_ok();
    let containers = containers.unwrap_or_default();
    let mut servers = Vec::new();
    let mut recorded_ids = Vec::new();
    for identity in server_folders(db_dir)? {
        let record = server::read_record(&db_dir.join(&identity));
        if let Ok(Some(r)) = &record {
            recorded_ids.extend(r.shards.iter().map(|s| s.container_id.clone()));
        }
        servers.push(server_report(db_dir, &identity, record, &containers, queue));
    }
    let stray_containers = containers
        .iter()
        .filter(|c| !recorded_ids.contains(&c.id))
        .map(|c| c.name.clone())
        .collect();
    Ok(Report {
        docker: docker_ok,
        servers,
        stray_containers,
    })
}

/// The name of every container that carries the label of the home whose database folder is
/// `db_dir`. A home that never started a server names none, and Docker is not asked.
pub fn home_containers(db_dir: &Path) -> fastgate_diag::Result<Vec<String>> {
    if server_folders(db_dir)?.is_empty() {
        return Ok(Vec::new());
    }
    docker::available()?;
    let found = docker::list(&server::home_tag(db_dir))?;
    Ok(found.into_iter().map(|c| c.name).collect())
}

/// The name of each server folder in `db_dir`, in order.
pub fn server_folders(db_dir: &Path) -> fastgate_diag::Result<Vec<String>> {
    let entries = match std::fs::read_dir(db_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(server::state_error(db_dir, "read", &e)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| server::state_error(db_dir, "read", &e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if ident::Identity::parse(&name).is_some() && entry.path().is_dir() {
            out.push(name);
        }
    }
    out.sort();
    Ok(out)
}

fn server_report(
    db_dir: &Path,
    identity: &str,
    record: fastgate_diag::Result<Option<Record>>,
    containers: &[docker::Found],
    queue: Option<&Store>,
) -> ServerReport {
    let (record, problem) = match record {
        Ok(r) => (r, None),
        Err(d) => (None, Some(d.cause)),
    };
    let record = record.as_ref();
    let dir = db_dir.join(identity);
    let in_use = lock::try_acquire(&dir.join("lock"), Mode::Exclusive)
        .map(|h| h.is_none())
        .unwrap_or(true);
    let password = server::read_password(&dir).ok();
    let shards = record
        .map(|r| {
            r.shards
                .iter()
                .map(|s| shard_report(s, password.as_deref(), containers, queue))
                .collect()
        })
        .unwrap_or_default();
    ServerReport {
        identity: identity.to_owned(),
        image: record.map(|r| r.image.clone()),
        idle_seconds: idle_seconds(&dir),
        in_use,
        problem,
        shards,
    }
}

/// Seconds since the server's `used` file was touched.
pub fn idle_seconds(dir: &Path) -> Option<u64> {
    let modified = std::fs::metadata(dir.join("used"))
        .and_then(|m| m.modified())
        .ok()?;
    SystemTime::now()
        .duration_since(modified)
        .ok()
        .map(|d| d.as_secs())
}

fn shard_report(
    shard: &server::Shard,
    password: Option<&str>,
    containers: &[docker::Found],
    queue: Option<&Store>,
) -> ShardReport {
    let running = containers
        .iter()
        .any(|c| c.id == shard.container_id && c.running);
    let mut report = ShardReport {
        container: shard.container.clone(),
        port: shard.port,
        running,
        unreachable: None,
        templates: Vec::new(),
        builds: Vec::new(),
        copies: Vec::new(),
        runs: Vec::new(),
    };
    let Some(password) = password else {
        report.unreachable = Some("no password file".into());
        return report;
    };
    let read = server::management(shard.port, password)
        .and_then(|mut c| Ok((records::databases(&mut c)?, records::runs(&mut c)?)));
    match read {
        Ok((dbs, runs)) => fill(&mut report, dbs, runs, queue),
        Err(e) => report.unreachable = Some(e.to_string()),
    }
    report
}

fn fill(
    report: &mut ShardReport,
    dbs: Vec<records::DbRow>,
    runs: Vec<records::RunRow>,
    queue: Option<&Store>,
) {
    for db in dbs {
        let run = ident::run_of_copy(&db.name).map(str::to_owned);
        let build = db.name.starts_with(ident::BUILD_PREFIX);
        let entry = DbReport {
            name: db.name,
            bytes: db.bytes,
            run: run.clone(),
            age_seconds: db.age_seconds,
        };
        if run.is_some() {
            report.copies.push(entry);
        } else if build {
            report.builds.push(entry);
        } else {
            report.templates.push(entry);
        }
    }
    report.runs = runs
        .into_iter()
        .map(|r| RunReport {
            state: match crate::borrower::tree(queue, &r.queue_run) {
                TreeState::Running => "live",
                TreeState::Exited => "retired",
                TreeState::Unknown => "unknown",
            },
            run: r.run,
            database: r.database,
            project_root: r.project_root,
            pid: r.pid,
            started_at: r.started_at,
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, age: Option<u64>) -> records::DbRow {
        records::DbRow {
            name: name.to_owned(),
            is_template: false,
            bytes: 1,
            age_seconds: age,
        }
    }

    #[test]
    fn an_unfinished_build_is_not_listed_as_a_template_and_a_copy_shows_its_age() {
        let mut report = ShardReport {
            container: "c".into(),
            port: 1,
            running: true,
            unreachable: None,
            templates: Vec::new(),
            builds: Vec::new(),
            copies: Vec::new(),
            runs: Vec::new(),
        };
        let copy = format!(
            "{}{}_{}",
            ident::COPY_PREFIX,
            "a".repeat(16),
            "b".repeat(32)
        );
        let dbs = vec![
            row(&format!("{}k", ident::TEMPLATE_PREFIX), None),
            row(&format!("{}k_1", ident::BUILD_PREFIX), None),
            row(&copy, Some(42)),
        ];
        fill(&mut report, dbs, Vec::new(), None);
        let names = |v: &[DbReport]| v.iter().map(|d| d.name.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(&report.templates),
            [format!("{}k", ident::TEMPLATE_PREFIX)]
        );
        assert_eq!(
            names(&report.builds),
            [format!("{}k_1", ident::BUILD_PREFIX)]
        );
        assert_eq!(report.copies[0].age_seconds, Some(42));
        assert_eq!(
            report.copies[0].run.as_deref(),
            Some("a".repeat(16).as_str())
        );
    }
}
