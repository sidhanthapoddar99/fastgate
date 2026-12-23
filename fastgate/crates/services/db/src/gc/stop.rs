//! Stop only an idle server whose ownership is still proved.
use super::*;

/// Stop a server no run holds, under its exclusive lock, when it is idle enough. The record is read
/// again under the lock, so a server a run started meanwhile is seen as it is now.
pub(super) fn stop_if_idle(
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
    if expected.is_some() {
        return retire_ended(db_dir, dir, identity, &record, report);
    }
    remove_if_empty(db_dir, dir, identity, &record, report)
}

/// Retire a server whose runs have all ended and run their hooks. A server made for one run alone
/// goes whole, because whatever it still holds is that run's; any other only when proved empty.
pub(super) fn retire_ended(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    record: &Record,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    if record.dedicated {
        return remove_server(db_dir, dir, identity, record, report);
    }
    remove_if_empty(db_dir, dir, identity, record, report)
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
    remove_server(db_dir, dir, identity, record, report)
}

/// Remove a server's containers and its record, whatever databases it still holds.
fn remove_server(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    record: &Record,
    report: &mut Report,
) -> fastgate_diag::Result<()> {
    let tag = server::home_tag(db_dir);
    for shard in &record.shards {
        docker::remove(&shard.container_id, &tag, identity)?;
        report.removed_containers.push(shard.container.clone());
    }
    let _ = std::fs::remove_file(dir.join("server.json"));
    // Housekeeping: what stays now goes when the next server stops.
    let _ = server::admin::remove_gone();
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
