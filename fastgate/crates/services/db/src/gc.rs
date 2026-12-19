//! Garbage collection: drop the copies of runs whose processes are gone, forget those runs, and
//! stop servers that sat idle past their limit.
//!
//! A copy is dropped only on a server this home started, only with a broker name, and only when its
//! run is recorded and the queue verified its tree retired. Anything uncertain is kept and reported,
//! because dropping a live test's database would fail
//! it for no reason of its own. A server is reached only once Docker shows its recorded container on
//! its recorded port, and a container is removed only by its recorded ID, under the server's lock.

use crate::Borrowers;
use crate::docker;
use crate::ident;
use crate::lock::{self, Mode};
use crate::records;
use crate::roles;
use crate::runfile::{CLOSING_EXTENSION, RunFile};
use crate::server::{self, Found, Record, sql_error};
use crate::wire::Conn;
use fastgate_base::RunId;
use fastgate_diag::Diagnostic;
use fastgate_queue::TreeState;
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

mod degraded;
pub(crate) use degraded::recover_degraded;
#[cfg(test)]
mod tests;

/// How long `gc` keeps what nothing uses: an ended run's case records, and a template no run used.
pub const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);

/// What `gc` may stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Servers idle past this long, and no run holding them.
    IdleFor(Duration),
    /// Every server no run holds now.
    Unheld,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub dropped_copies: Vec<String>,
    pub forgotten_runs: Vec<String>,
    /// Copies kept, each with why.
    pub kept: Vec<String>,
    pub stopped_servers: Vec<String>,
    pub removed_containers: Vec<String>,
    /// Ended runs whose case records were older than a week and were removed.
    pub pruned_records: Vec<String>,
    /// Templates no run used for a week, dropped.
    pub dropped_templates: Vec<String>,
    /// Template builds a killed builder left, dropped.
    pub dropped_builds: Vec<String>,
    /// Copy roles dropped because their copy was gone.
    pub dropped_roles: Vec<String>,
    /// What could not be collected, each with why. Any entry makes the collection could-not-run.
    pub not_collected: Vec<String>,
    /// The errors behind `not_collected`.
    #[serde(skip)]
    pub errors: Vec<Diagnostic>,
}

impl Report {
    fn failed(&mut self, what: &str, d: Diagnostic) {
        self.not_collected.push(format!("{what}: {}", d.cause));
        self.errors.push(d);
    }
}

/// Collect the home's `db/` folder at `db_dir`. A server that cannot be collected is reported in
/// `not_collected` and the others are still collected.
pub fn collect(
    db_dir: &Path,
    queue: Option<Borrowers<'_>>,
    stop: Stop,
) -> fastgate_diag::Result<Report> {
    let servers = crate::status::server_folders(db_dir)?;
    let mut report = Report::default();
    // A server's folder is made before its first container starts, so a home with no server folder
    // never started one: nothing to collect, and no need to reach Docker.
    if servers.is_empty() {
        return Ok(report);
    }
    docker::available()?;
    for identity in servers {
        let dir = db_dir.join(&identity);
        report.pruned_records.extend(crate::prune::case_records(
            &dir,
            KEEP,
            std::time::SystemTime::now(),
        ));
        if let Err(d) = collect_server(db_dir, &dir, &identity, queue, stop, &mut report) {
            report.failed(&format!("server {identity}"), *d);
        }
    }
    if let Err(d) = remove_strays(db_dir, &mut report) {
        report.failed("stray containers", *d);
    }
    Ok(report)
}

fn collect_server(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    queue: Option<Borrowers<'_>>,
    stop: Stop,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    match server::found(db_dir, dir, identity)? {
        Found::Ready(record, password) => {
            closing_runs(dir, queue, report)?;
            for shard in &record.shards {
                if let Err(d) = shard_gc(dir, shard, &password, queue, report) {
                    report.failed(&shard.container, *d);
                }
            }
            templates_gc(dir, &record, &password, report)?;
        }
        Found::Degraded { .. } => {
            repair_if_unheld(db_dir, dir, identity, queue, report)?;
        }
        Found::Gone => {}
    }
    stop_if_idle(db_dir, dir, identity, stop, report)
}

fn repair_if_unheld(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    queue: Option<Borrowers<'_>>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let held = lock::try_acquire(&dir.join("lock"), Mode::Exclusive)
        .map_err(|e| server::state_error(dir, "locked", &e))?;
    let (Some(queue), Some(_held)) = (queue, held) else {
        report.kept.push(format!(
            "server {identity}: a shard is missing and borrowers may be active"
        ));
        return Ok(());
    };
    if let Found::Degraded {
        record,
        password,
        available,
    } = server::found(db_dir, dir, identity)?
    {
        recover_degraded(dir, &record, &password, &available, Some(queue), report)?;
    }
    Ok(())
}

/// Unused templates and dead builds, only while no run holds the server.
fn templates_gc(
    dir: &Path,
    record: &Record,
    password: &str,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let held = lock::try_acquire(&dir.join("lock"), Mode::Exclusive)
        .map_err(|e| server::state_error(dir, "locked", &e))?;
    if held.is_none() {
        return Ok(());
    }
    let now = std::time::SystemTime::now();
    report
        .dropped_templates
        .extend(crate::unused::drop_templates(dir, record, password, now)?);
    report
        .dropped_builds
        .extend(crate::unused::drop_builds(record, password)?);
    Ok(())
}

/// At a run's start: drop the copies of this server's ended runs, as `gc` does. Best effort, because
/// `gc` collects whatever this leaves.
pub(crate) fn ended_runs(server: &server::Server, queue: Borrowers<'_>) {
    let mut ignored = Report::default();
    let _ = closing_runs(&server.dir, Some(queue), &mut ignored);
    for shard in &server.record.shards {
        let _ = shard_gc(
            &server.dir,
            shard,
            &server.password,
            Some(queue),
            &mut ignored,
        );
    }
}

/// Continue a revoked run even if all its SQL reservations have already been released.
fn closing_runs(
    dir: &Path,
    queue: Option<Borrowers<'_>>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let Some(queue) = queue else {
        return Ok(());
    };
    for path in server::run_paths(dir)? {
        let path = path?;
        if path.extension().is_none_or(|ext| ext != CLOSING_EXTENSION) {
            continue;
        }
        let run = match RunFile::read(&path) {
            Ok(run) if run.closing_path() == path => run,
            Ok(_) => {
                report.failed(
                    "database cleanup record",
                    *server::state_error(
                        &path,
                        "verified",
                        &std::io::ErrorKind::InvalidData.into(),
                    ),
                );
                continue;
            }
            Err(_) if !path.exists() => continue,
            Err(e) => {
                report.failed("database cleanup record", *e);
                continue;
            }
        };
        if queue.prepare(&run.queue_run) == TreeState::Exited {
            record_close(&run, queue, report);
        } else {
            report.kept.push(format!(
                "run {}: the queue could not verify its tree exited",
                run.run
            ));
        }
    }
    Ok(())
}

/// At a run's start: stop this home's other servers that no run holds and that sat unused past
/// `idle`, so a changed setting or a moved tag does not leave the old server holding its memory until
/// someone runs `gc`. Best effort, because `gc` stops whatever this leaves.
pub(crate) fn idle_others(db_dir: &Path, keep: &str, idle: Duration) {
    let Ok(servers) = crate::status::server_folders(db_dir) else {
        return;
    };
    let mut ignored = Report::default();
    for identity in servers.iter().filter(|i| *i != keep) {
        let dir = db_dir.join(identity);
        let _ = stop_if_idle(db_dir, &dir, identity, Stop::IdleFor(idle), &mut ignored);
    }
}

fn shard_gc(
    dir: &Path,
    shard: &server::Shard,
    password: &str,
    queue: Option<Borrowers<'_>>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let mut mgmt =
        server::management(shard.port, password).map_err(|e| sql_error("reach the server", &e))?;
    records::check_format(&mut mgmt)
        .map_err(|e| sql_error("read the broker's record format", &e))?;
    let runs = records::runs(&mut mgmt).map_err(|e| sql_error("read the run records", &e))?;
    // The connection holds one of the server's two management places. It is let go before the
    // first run is checked with the queue, because that check may wait and retiring a run opens
    // management connections of its own; with no such run it serves the reads below as well.
    let mut held = Some(mgmt);
    for run in &runs {
        if dir
            .join("runs")
            .join(format!("{}.{CLOSING_EXTENSION}", run.run))
            .exists()
        {
            continue;
        }
        held = None;
        match prepared_tree(queue, &run.queue_run) {
            TreeState::Exited => {
                let queue = queue.expect("a known tree state needs a queue");
                retire_run(dir, shard.port, password, run, queue, report)?;
            }
            TreeState::Running => {}
            TreeState::Unknown => report.kept.push(format!(
                "run {}: the queue could not verify its tree exited",
                run.run
            )),
        }
    }
    let mut mgmt = match held {
        Some(mgmt) => mgmt,
        None => server::management(shard.port, password)
            .map_err(|e| sql_error("reach the server", &e))?,
    };
    for role in roles::lost(&mut mgmt).map_err(|e| sql_error("list the copies' roles", &e))? {
        if ident::run_of_copy(&role).is_some_and(|id| runs.iter().all(|row| row.run != id)) {
            report
                .kept
                .push(format!("{role}: its role has no recorded run ownership"));
        }
    }
    let recorded: Vec<&str> = runs.iter().map(|r| r.run.as_str()).collect();
    for db in records::databases(&mut mgmt).map_err(|e| sql_error("list databases", &e))? {
        if let Some(run) = ident::run_of_copy(&db.name).filter(|r| !recorded.contains(r)) {
            report.kept.push(format!(
                "{}: its run {run} is not recorded, so its owner is unknown",
                db.name
            ));
        }
    }
    Ok(())
}

fn prepared_tree(queue: Option<Borrowers<'_>>, run: &RunId) -> TreeState {
    queue.map_or(TreeState::Unknown, |queue| queue.prepare(run))
}

/// Finish a run whose processes are all gone, as its session's end would have: clean up every copy
/// it leases, then forget it. A run with copies but no run file cannot run their `before-drop`, so
/// they are kept and reported.
fn retire_run(
    dir: &Path,
    port: u16,
    password: &str,
    row: &records::RunRow,
    queue: Borrowers<'_>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    // A run on several shards is listed once per shard; it is finished at the first.
    let run = &row.run;
    if report.forgotten_runs.contains(run) {
        return Ok(());
    }
    match RunFile::read(&dir.join("runs").join(format!("{run}.json"))) {
        Ok(rf) => {
            if rf.queue_run != row.queue_run || rf.run != *run {
                return Err(Diagnostic::error(
                    &fastgate_diag::codes::db::BAD_STATE,
                    format!("run {run}: the run file and server record disagree"),
                )
                .boxed());
            }
            record_close(&rf, queue, report);
        }
        Err(e) => {
            let mut management = server::management(port, password)
                .map_err(|e| sql_error("reach the server", &e))?;
            if copies_of(&mut management, run)?.is_empty() {
                records::forget_run(&mut management, run)
                    .map_err(|e| sql_error("forget a run", &e))?;
                report.forgotten_runs.push(run.to_owned());
            } else {
                report.failed(
                    &format!("run {run}"),
                    Diagnostic {
                        cause: format!(
                            "its copies are kept, because their before-drop needs the run file: {}",
                            e.cause
                        ),
                        ..*e
                    },
                );
            }
        }
    }
    Ok(())
}

fn record_close(run: &RunFile, queue: Borrowers<'_>, report: &mut Report) {
    let closed = crate::session::finish_run(run, queue);
    finish_report(run, closed, report);
}

fn finish_report(run: &RunFile, closed: crate::session::Closed, report: &mut Report) {
    report.dropped_copies.extend(closed.cleaned);
    if closed.failures.is_empty() {
        report.forgotten_runs.push(run.run.clone());
    }
    for failure in closed.failures {
        report.failed(&format!("run {}", run.run), failure);
    }
}

fn copies_of(mgmt: &mut Conn, run: &str) -> fastgate_diag::Result<Vec<String>> {
    Ok(records::databases(mgmt)
        .map_err(|e| sql_error("list databases", &e))?
        .into_iter()
        .filter(|d| ident::run_of_copy(&d.name) == Some(run))
        .map(|d| d.name)
        .collect())
}

/// Stop a server no run holds, under its exclusive lock, when it is idle enough. The record is read
/// again under the lock, so a server a run started meanwhile is seen as it is now.
fn stop_if_idle(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    stop: Stop,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let idle = crate::status::idle_seconds(dir);
    let due = match stop {
        Stop::Unheld => true,
        Stop::IdleFor(limit) => idle.is_none_or(|s| s >= limit.as_secs()),
    };
    if !due {
        return Ok(());
    }
    stop_unheld(db_dir, dir, identity, None, report)
}

/// The last worker group returns its Docker allowance when the target closes.
/// A retry may find another generation of the same server. Leave that group to its owners.
pub(crate) fn stop_workers(dir: &Path, expected: &Record) -> fastgate_diag::Result<()> {
    let home = dir.parent().expect("a server has a home");
    let mut report = Report::default();
    stop_unheld(home, dir, &expected.identity, Some(expected), &mut report)?;
    if let Some(why) = report.kept.pop() {
        return Err(Diagnostic::error(&fastgate_diag::codes::db::BAD_STATE, why).boxed());
    }
    Ok(())
}

fn stop_unheld(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    expected: Option<&Record>,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let path = dir.join("lock");
    let mut held = lock::try_acquire(&path, Mode::Exclusive)
        .map_err(|e| server::state_error(dir, "locked", &e))?;
    if held.is_none() && expected.is_some() {
        // Another session shares this lock. Wait only for exclusive maintenance to finish
        // before the last worker checks whether it can release the containers.
        drop(
            lock::acquire(&path, Mode::Shared)
                .map_err(|e| server::state_error(dir, "locked", &e))?,
        );
        held = lock::try_acquire(&path, Mode::Exclusive)
            .map_err(|e| server::state_error(dir, "locked", &e))?;
    }
    let Some(_held) = held else {
        return Ok(());
    };
    // A server with no record is already stopped; a container it left is a stray.
    let Some(record) = server::read_record(dir)? else {
        return Ok(());
    };
    if expected.is_some_and(|owner| *owner != record) {
        return Ok(());
    }
    if server::has_run_files(dir)? {
        if expected.is_some() {
            report.kept.push(format!(
                "server {identity}: borrower records remain after cleanup"
            ));
        }
        return Ok(());
    }
    remove_if_empty(db_dir, dir, identity, &record, report)
}

fn remove_if_empty(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    record: &Record,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let empty = match server::found(db_dir, dir, identity)? {
        Found::Ready(_, password) => shards_empty(
            record,
            &password,
            &(0..record.shards.len()).collect::<Vec<_>>(),
        )?,
        Found::Degraded {
            password,
            available,
            ..
        } => shards_empty(record, &password, &available)?,
        Found::Gone => false,
    };
    if !empty {
        report.kept.push(format!(
            "server {identity}: its databases or borrowers could not all be proved owned and idle"
        ));
        return Ok(());
    }
    let tag = server::home_tag(db_dir);
    for shard in &record.shards {
        docker::remove(&shard.container_id, &tag, identity)?;
        report.removed_containers.push(shard.container.clone());
    }
    let _ = std::fs::remove_file(dir.join("server.json"));
    report.stopped_servers.push(identity.to_owned());
    Ok(())
}

pub(crate) fn shards_empty(
    record: &Record,
    password: &str,
    available: &[usize],
) -> fastgate_diag::Result<bool> {
    for (index, shard) in record.shards.iter().enumerate() {
        if !available.contains(&index) {
            if docker::inspect(&shard.container_id)?.is_some() {
                return Ok(false);
            }
            continue;
        }
        let mut conn = server::management(shard.port, password)
            .map_err(|e| sql_error("verify the shard is unused", &e))?;
        if !shard_owned_and_idle(&mut conn, password)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn shard_owned_and_idle(conn: &mut Conn, password: &str) -> fastgate_diag::Result<bool> {
    let dbs = conn
        .query("SELECT datname FROM pg_database")
        .map_err(|e| sql_error("verify all database owners", &e))?;
    for row in dbs {
        let [Some(name)] = row.as_slice() else {
            return Ok(false);
        };
        if !crate::template::owned(conn, name, password)? {
            return Ok(false);
        }
    }
    let entries = records::runs(conn)
        .and_then(|runs| Ok(!runs.is_empty() || !roles::lost(conn)?.is_empty()))
        .map_err(|e| sql_error("verify database borrowers", &e))?;
    Ok(!entries)
}

/// Containers labelled with this home that no server record names, such as one whose start was
/// killed before its record was written. Each is removed by ID while its server's exclusive lock is
/// held, after its record is read again under that lock, so a server a run is starting or using is
/// never taken for a stray.
fn remove_strays(db_dir: &Path, report: &mut Report) -> fastgate_diag::Result<()> {
    let tag = server::home_tag(db_dir);
    for found in docker::list(&tag)? {
        if ident::Identity::parse(&found.identity).is_none() {
            continue;
        }
        let dir = db_dir.join(&found.identity);
        std::fs::create_dir_all(&dir).map_err(|e| server::state_error(&dir, "created", &e))?;
        let Some(_held) = lock::try_acquire(&dir.join("lock"), Mode::Exclusive)
            .map_err(|e| server::state_error(&dir, "locked", &e))?
        else {
            continue;
        };
        let recorded = server::read_record(&dir)?
            .is_some_and(|r| r.shards.iter().any(|s| s.container_id == found.id));
        if recorded {
            continue;
        }
        if docker::inspect(&found.id)?.is_some_and(|container| container.never_started) {
            docker::remove(&found.id, &tag, &found.identity)?;
            report.removed_containers.push(found.name);
        } else {
            report.kept.push(format!(
                "{0}: the record that holds its password is gone, so nothing can tell whether a run \
                 still uses it; when none does, `docker rm -f {0}` removes it",
                found.name
            ));
        }
    }
    Ok(())
}
