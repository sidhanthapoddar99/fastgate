//! One run's database pool. Each slot is a durable lease before any SQL makes a copy.
//! Ready copies are offline. Used copies can only be destroyed, and spend a retirement slot
//! once their connections are fenced. The session holds the server pin and joins this worker.

use super::*;
use crate::lease::PoolState;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub(crate) const MAX_DEPTH: u32 = 4;
const POLL: Duration = Duration::from_millis(10);

#[derive(Debug)]
pub(crate) struct Worker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<fast_gate_diag::Result<()>>>,
}

impl Worker {
    pub(crate) fn start(run: &RunFile) -> fast_gate_diag::Result<Option<Self>> {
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

    pub(crate) fn close(&mut self) -> fast_gate_diag::Result<()> {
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

fn work(run: &RunFile, stop: &AtomicBool) -> fast_gate_diag::Result<()> {
    while !stop.load(Ordering::Acquire) {
        let _admitted = admitted(run)?;
        let current = snapshot(run)?;
        if let Some(lease) = current.iter().find(|lease| retired(lease)) {
            cleanup(run, lease).result?;
        } else if filling_or_ready(&current) < depth(run) {
            refill(run)?;
        } else {
            drop(_admitted);
            thread::park_timeout(POLL);
        }
    }
    drain(run)
}

/// Return the pool's offline copies under the same scope and server pin that made them.
fn drain(run: &RunFile) -> fast_gate_diag::Result<()> {
    let _admitted = admitted(run)?;
    for lease in snapshot(run)?.into_iter().filter(owned_and_offline) {
        let _copy = copy_lock(run, &lease.name)?;
        let path = Lease::path(&run.cases_dir, &lease.name);
        if !path
            .try_exists()
            .map_err(|e| crate::server::state_error(&path, "read", &e))?
        {
            continue;
        }
        let lease = Lease::read(&path)?;
        if owned_and_offline(&lease) {
            clean_locked(run, lease, None, None).result?;
        }
    }
    Ok(())
}

fn refill(run: &RunFile) -> fast_gate_diag::Result<()> {
    let shard = pick_shard(run, None)?;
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
    shard: usize,
    case: Option<&str>,
    by: By,
    owner: u32,
    timings: &mut CopyTimings,
) -> fast_gate_diag::Result<Option<Lease>> {
    if !enabled(run, shard) {
        return Ok(None);
    }
    for ready in snapshot(run)?
        .into_iter()
        .filter(|lease| is_ready(lease, shard))
    {
        let _copy = copy_lock(run, &ready.name)?;
        let _width = case_width(run)?;
        let path = Lease::path(&run.cases_dir, &ready.name);
        if !path
            .try_exists()
            .map_err(|e| crate::server::state_error(&path, "read", &e))?
        {
            continue;
        }
        let current = Lease::read(&path)?;
        if !is_ready(&current, shard) {
            continue;
        }
        check_width(run, false)?;
        return transfer(
            run,
            &current,
            Lease::new(&current.copy(run), shard, case, by, owner),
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
    timings: &mut CopyTimings,
) -> fast_gate_diag::Result<Lease> {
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
    Ok(borrower)
}

/// Only the wrapper that proved its whole case tree retired may call this.
pub(crate) fn defer(run: &RunFile, opened: &Opened) -> fast_gate_diag::Result<Option<u64>> {
    if !enabled(run, opened.lease.shard) {
        return Ok(None);
    }
    let _admitted = admitted(run)?;
    let _copy = copy_lock(run, &opened.lease.name)?;
    let path = Lease::path(&run.cases_dir, &opened.lease.name);
    let mut lease = Lease::read(&path)?;
    if lease != opened.lease || !lease.online() || lease.hook_in_flight {
        return Err(fault("the case lease changed before pool retirement"));
    }
    if !reserve_retirement(run, &mut lease)? {
        return Ok(None);
    }
    let started = Instant::now();
    finish_hook(run, opened, &mut lease)?;
    let hook_ms = started.elapsed().as_millis() as u64;
    fence(run, &mut lease)?;
    Ok(Some(hook_ms))
}

fn reserve_retirement(run: &RunFile, lease: &mut Lease) -> fast_gate_diag::Result<bool> {
    let _width = case_width(run)?;
    if leases(run)?
        .iter()
        .filter(|lease| lease.pool == Some(PoolState::Retiring))
        .count()
        >= depth(run)
    {
        return Ok(false);
    }
    lease.pool = Some(PoolState::Retiring);
    lease.write(&run.cases_dir)?;
    Ok(true)
}

fn finish_hook(run: &RunFile, opened: &Opened, lease: &mut Lease) -> fast_gate_diag::Result<()> {
    let Some(hook) = run
        .before_drop
        .as_ref()
        .filter(|hook| !lease.before_drop_done && hook.matches(lease.case.as_deref()))
    else {
        return Ok(());
    };
    let published = {
        let mut conn = management(run, lease.shard)?;
        copy::published(&mut conn, &lease.copy(run))?
    };
    if published {
        before_drop(run, &opened.urls, &opened.bound, lease, hook, None)?;
    }
    Ok(())
}

fn fence(run: &RunFile, lease: &mut Lease) -> fast_gate_diag::Result<()> {
    let _width = case_width(run)?;
    let mut conn = registered_management(run, lease.shard, &mut CopyTimings::default())?;
    // The separate retirement slot is already reserved above. No capacity is released until
    // the database rejects connections and all existing backends have gone.
    crate::access::change(run, lease, &mut conn, true, true)
}

fn enabled(run: &RunFile, shard: usize) -> bool {
    depth(run) > 0 && shard < run.shared_shards.unwrap_or(run.ports.len())
}

fn depth(run: &RunFile) -> usize {
    run.pool_copies.unwrap_or(0) as usize
}

fn is_ready(lease: &Lease, shard: usize) -> bool {
    lease.pool == Some(PoolState::Ready) && lease.shard == shard && offline(lease)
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

fn leases(run: &RunFile) -> fast_gate_diag::Result<Vec<Lease>> {
    crate::lease::list(&run.cases_dir)?
        .into_iter()
        .map(|path| Lease::read(&path))
        .collect()
}

fn snapshot(run: &RunFile) -> fast_gate_diag::Result<Vec<Lease>> {
    let _width = case_width(run)?;
    leases(run)
}

fn fault(cause: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(&code::COPY_FAILED, cause))
}
