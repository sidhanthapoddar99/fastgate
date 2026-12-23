//! One run's database pool. Each slot is a durable lease before any SQL makes a copy.
//! Ready copies are offline. Used copies can only be destroyed, and spend a retirement slot
//! once their connections are fenced. The session holds the server pin and joins this worker.

use super::*;
use crate::lease::PoolState;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

mod retirement;
pub(crate) use retirement::defer;

pub(crate) const MAX_DEPTH: u32 = 4;
const POLL: Duration = Duration::from_millis(10);

#[derive(Debug)]
pub(crate) struct Worker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<fastgate_diag::Result<()>>>,
}

impl Worker {
    pub(crate) fn start(run: &RunFile) -> fastgate_diag::Result<Option<Self>> {
        if depth(run) == 0 {
            return Ok(None);
        }
        let path = run.cases_dir.join("pool-worker.lock");
        let worker = crate::lock::try_acquire(&path, crate::lock::Mode::Exclusive)
            .map_err(|e| crate::server::state_error(&path, "locked", &e))?
            .ok_or_else(|| fault("this run already has a database pool worker"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let asked = Arc::clone(&stop);
        let run = run.clone();
        let thread = thread::Builder::new()
            .name("database-copy-pool".into())
            .spawn(move || {
                let _worker = worker;
                work(&run, &asked)
            })
            .map_err(|e| fault(format!("could not start the database pool: {e}")))?;
        Ok(Some(Self {
            stop,
            thread: Some(thread),
        }))
    }

    pub(crate) fn close(&mut self) -> fastgate_diag::Result<()> {
        self.stop.store(true, Ordering::Release);
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        thread.thread().unpark();
        thread
            .join()
            .map_err(|_| fault("the database pool stopped unexpectedly"))?
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn work(run: &RunFile, stop: &AtomicBool) -> fastgate_diag::Result<()> {
    let result = fill_and_retire(run, stop);
    keep_errors(result, drain(run))
}

fn fill_and_retire(run: &RunFile, stop: &AtomicBool) -> fastgate_diag::Result<()> {
    while !stop.load(Ordering::Acquire) {
        let _admitted = admitted(run)?;
        let current = snapshot(run)?;
        if let Some(lease) = current.iter().find(|lease| retired(lease)) {
            if !enabled(run, lease.shard) {
                return Err(fault("the pool lease is outside the shared shards"));
            }
            cleanup(run, lease).result?;
        } else if filling_or_ready(&current) < depth(run) {
            refill(run)?;
        } else {
            drop(_admitted);
            thread::park_timeout(POLL);
        }
    }
    Ok(())
}

/// Return the pool's offline copies under the same scope and server pin that made them.
fn drain(run: &RunFile) -> fastgate_diag::Result<()> {
    let _admitted = admitted(run)?;
    crate::lease::list(&run.cases_dir)?
        .iter()
        .map(|path| drain_copy(run, path))
        .fold(Ok(()), keep_errors)
}

fn drain_copy(run: &RunFile, path: &Path) -> fastgate_diag::Result<()> {
    let Some(lease) = read_for_drain(run, path)? else {
        return Ok(());
    };
    let _copy = copy_lock(run, &lease.name)?;
    match read_for_drain(run, path)? {
        Some(current) => clean_locked(run, current, None, None).result,
        None => Ok(()),
    }
}

fn read_for_drain(run: &RunFile, path: &Path) -> fastgate_diag::Result<Option<Lease>> {
    if !path
        .try_exists()
        .map_err(|e| crate::server::state_error(path, "read", &e))?
    {
        return Ok(None);
    }
    let lease = Lease::read(path)?;
    if Lease::path(&run.cases_dir, &lease.name) != path {
        return Err(fault("the pool lease did not match its recorded name"));
    }
    if lease.pool.is_some() && !enabled(run, lease.shard) {
        return Err(fault("the pool lease is outside the shared shards"));
    }
    Ok(owned_and_offline(&lease).then_some(lease))
}

fn keep_errors(
    first: fastgate_diag::Result<()>,
    next: fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()> {
    match (first, next) {
        (Err(first), Err(next)) => {
            let joined = (*first).note(format!("pool cleanup also failed: {}", next.cause));
            Err(next
                .notes
                .into_iter()
                .fold(joined, Diagnostic::note)
                .boxed())
        }
        (first, next) => first.and(next),
    }
}

fn refill(run: &RunFile) -> fastgate_diag::Result<()> {
    let shard = pick_shared_shard(run.shared_shards)?;
    for _ in 0..copy::DRAWS {
        let planned = copy::plan_with(&run.run, run.schemas.len(), |name| {
            Ok(run.copy_password(name))
        })?;
        let mut lease = Lease::new(&planned, shard, None, By::Wrap, std::process::id());
        lease.parked = true;
        lease.before_drop_done = true;
        lease.pool = Some(PoolState::Filling);
        if !lease.reserve(&run.cases_dir)? {
            continue;
        }
        let options = copy::Options {
            limit: Some(run.connection_limit),
            standby: true,
            ..copy::Options::default()
        };
        if create_reserved(run, &lease, &planned, options, &mut CopyTimings::default())? {
            lease.pool = Some(PoolState::Ready);
            return lease.write(&run.cases_dir);
        }
    }
    Err(copy::all_taken())
}

/// The caller holds shared admission. A ready lease is transferred once under the copy and width
/// locks before SQL enables its new owner. An uncertain transfer never returns to the pool.
pub(super) fn borrow(
    run: &RunFile,
    shared: usize,
    case: Option<&str>,
    by: By,
    owner: u32,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Option<Lease>> {
    if depth(run) == 0 {
        return Ok(None);
    }
    for ready in snapshot(run)?
        .into_iter()
        .filter(|lease| is_ready(lease, shared))
    {
        let _copy = copy_lock(run, &ready.name)?;
        let width = case_width(run)?;
        let path = Lease::path(&run.cases_dir, &ready.name);
        if !path
            .try_exists()
            .map_err(|e| crate::server::state_error(&path, "read", &e))?
        {
            continue;
        }
        let current = Lease::read(&path)?;
        if current.name != ready.name {
            return Err(fault("the pool lease did not match its recorded name"));
        }
        if !is_ready(&current, shared) {
            continue;
        }
        check_width(run, false)?;
        return transfer(
            run,
            &current,
            Lease::new(&current.copy(run), current.shard, case, by, owner),
            width,
            timings,
        )
        .map(Some);
    }
    Ok(None)
}

fn transfer(
    run: &RunFile,
    ready: &Lease,
    mut borrower: Lease,
    width: Option<crate::lock::Held>,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Lease> {
    let mut conn = registered_management(run, ready.shard, timings)?;
    borrower.parked = true;
    borrower.transition = Some(Transition::Resuming);
    borrower.before_drop_done = true;
    elapsed(&mut timings.lease_write_us, || {
        borrower.write(&run.cases_dir)
    })?;
    elapsed(&mut timings.role_acl_us, || {
        copy::activate(&mut conn, &ready.copy(run))
    })?;
    borrower.parked = false;
    borrower.transition = None;
    borrower.before_drop_done = false;
    elapsed(&mut timings.lease_write_us, || {
        borrower.write(&run.cases_dir)
    })?;
    timings.pool_hit = true;
    // No other case waits for this connection's end.
    drop(width);
    Ok(borrower)
}

fn enabled(run: &RunFile, shard: usize) -> bool {
    depth(run) > 0 && shard < run.shared_shards
}

fn depth(run: &RunFile) -> usize {
    run.pool_copies.unwrap_or(0) as usize
}

fn is_ready(lease: &Lease, shared: usize) -> bool {
    lease.pool == Some(PoolState::Ready) && lease.shard < shared && offline(lease)
}

fn retired(lease: &Lease) -> bool {
    lease.pool == Some(PoolState::Retiring) && offline(lease)
}

fn offline(lease: &Lease) -> bool {
    lease.parked && lease.transition.is_none() && !lease.hook_in_flight
}

fn owned_and_offline(lease: &Lease) -> bool {
    lease.pool.is_some() && offline(lease)
}

fn filling_or_ready(leases: &[Lease]) -> usize {
    leases
        .iter()
        .filter(|lease| matches!(lease.pool, Some(PoolState::Filling | PoolState::Ready)))
        .count()
}

fn leases(run: &RunFile) -> fastgate_diag::Result<Vec<Lease>> {
    crate::lease::list(&run.cases_dir)?
        .into_iter()
        .map(|path| Lease::read(&path))
        .collect()
}

fn snapshot(run: &RunFile) -> fastgate_diag::Result<Vec<Lease>> {
    let _width = case_width(run)?;
    leases(run)
}

fn fault(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::COPY_FAILED, cause).boxed()
}
