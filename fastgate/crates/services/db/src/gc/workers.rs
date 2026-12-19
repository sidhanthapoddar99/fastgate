//! Recover just the servers created for this registration. Docker starts only after
//! the exact container ID is durable. A launcher loss does not release that charge.
use super::*;
use fastgate_diag::Result;
use fastgate_queue::Lease;
use fastgate_schedule::model::Registration;
use std::collections::{BTreeMap, BTreeSet};

fn refusal(why: &str) -> Box<Diagnostic> {
    Diagnostic::error(&fastgate_diag::codes::db::BAD_STATE, why)
        .note("External memory is still charged. Resolve ownership or Docker availability and run fastgate db gc --stop.")
        .boxed()
}

pub(crate) fn worker_handle(engine: &str, home: &str, identity: &str, id: &str) -> Result<String> {
    if !valid_id(id) || !valid_id(engine) || ident::Identity::parse(identity).is_none() {
        return Err(refusal("invalid private container receipt"));
    }
    Ok(format!("postgres/{home}/{engine}/{identity}/{id}"))
}

fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Called by the surviving starter for both normal and abnormal worker exits.
pub fn finish_workers(
    db_dir: &Path,
    lease: &Lease,
    maintain: crate::BorrowerMaintenance,
) -> Result<()> {
    let receipts = lease.services_to_retire()?;
    if receipts.is_empty() {
        return Ok(());
    }
    let queue = Borrowers::new(lease.store(), maintain);
    retire(
        db_dir,
        queue,
        &lease.registration(),
        &receipts,
        &mut Report::default(),
    )?;
    if !lease.services_to_retire()?.is_empty() {
        return Err(refusal("the external services belong to a different home"));
    }
    Ok(())
}

pub(super) fn abandoned(db_dir: &Path, queue: Borrowers<'_>, report: &mut Report) -> Result<()> {
    for (registration, receipts) in queue.store.abandoned_services()? {
        if let Err(e) = retire(db_dir, queue, &registration, &receipts, report) {
            report.failed("private database servers", *e);
        }
    }
    Ok(())
}

fn retire(
    db_dir: &Path,
    queue: Borrowers<'_>,
    owner: &Registration,
    receipts: &BTreeSet<String>,
    report: &mut Report,
) -> Result<()> {
    let tag = server::home_tag(db_dir);
    let prefix = format!("postgres/{tag}/");
    let ours: BTreeSet<_> = receipts
        .iter()
        .filter(|v| v.starts_with(&prefix))
        .cloned()
        .collect();
    if ours.is_empty() {
        return Ok(());
    }
    let groups = group_servers(&ours, &tag)?;
    for (identity, ids) in groups {
        retire_server(
            db_dir,
            &tag,
            identity,
            &ids,
            queue.returned(&owner.run),
            report,
        )?;
    }
    queue.store.services_retired(owner, &ours)
}

fn group_servers<'a>(
    ours: &'a BTreeSet<String>,
    tag: &str,
) -> Result<BTreeMap<&'a str, BTreeSet<&'a str>>> {
    let (engine, _) = docker::engine_memory()?;
    let mut groups = BTreeMap::<&str, BTreeSet<&str>>::new();
    for entry in ours {
        let parts = entry.split('/').collect::<Vec<_>>();
        let [_, _, actual, identity, id] = parts.as_slice() else {
            return Err(refusal("incomplete database ownership proof"));
        };
        if *actual != engine || *entry != worker_handle(&engine, tag, identity, id)? {
            return Err(refusal("the database worker's Docker engine changed"));
        }
        groups.entry(identity).or_default().insert(id);
    }
    Ok(groups)
}

fn pending(ids: &BTreeSet<&str>) -> Result<bool> {
    for id in ids {
        if docker::inspect(id)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn retire_server(
    db_dir: &Path,
    tag: &str,
    identity: &str,
    ids: &BTreeSet<&str>,
    queue: Borrowers<'_>,
    report: &mut Report,
) -> Result<()> {
    let dir = db_dir.join(identity);
    let lock = dir.join("lock");
    if !pending(ids)? {
        return Ok(());
    }
    let _held = lock::try_acquire(&lock, Mode::Exclusive)
        .map_err(|e| server::state_error(&dir, "locked", &e))?
        .ok_or_else(|| refusal("another borrower holds the worker server"))?;
    if let Some(record) = server::read_record(&dir)? {
        if record.identity != identity
            || !record
                .shards
                .iter()
                .all(|s| ids.contains(s.container_id.as_str()))
        {
            return Err(refusal("the worker server generation changed"));
        }
        retire_published(db_dir, &dir, &record, queue, report)?;
    } else {
        retire_unpublished(&dir, ids, tag, identity)?;
    }
    if pending(ids)? {
        return Err(refusal("worker containers remain after cleanup"));
    }
    Ok(())
}

fn retire_unpublished(dir: &Path, ids: &BTreeSet<&str>, tag: &str, identity: &str) -> Result<()> {
    // Death after Docker start, before server publication. No database could yet
    // be handed out. The IDs came directly from docker create under this lock.
    if server::has_run_files(dir)? {
        return Err(refusal("unverified worker run records"));
    }
    for id in ids {
        docker::remove(id, tag, identity)?;
    }
    Ok(())
}

fn retire_published(
    db_dir: &Path,
    dir: &Path,
    record: &Record,
    queue: Borrowers<'_>,
    report: &mut Report,
) -> Result<()> {
    let before = report.errors.len();
    match server::found(db_dir, dir, &record.identity)? {
        Found::Ready(_, password) => {
            closing_runs(dir, Some(queue), report)?;
            for shard in &record.shards {
                shard_gc(dir, shard, &password, Some(queue), report)?;
            }
        }
        Found::Degraded {
            password,
            available,
            ..
        } => {
            recover_degraded(dir, record, &password, &available, Some(queue), report)?;
        }
        Found::Gone => return Err(refusal("the database server record vanished")),
    }
    if report.errors.len() != before || server::has_run_files(dir)? {
        return Err(refusal("could not retire the worker's database run"));
    }
    // The server was made for this registration alone, and every run on it has ended and run
    // its hooks, so whatever it still holds is that run's: it goes whole, with no proof of empty.
    remove_server(db_dir, dir, &record.identity, record, report)
}
