//! Turn a retired wrapper's fenced copy into background drop work.

use super::*;

/// Only the wrapper that proved its whole case tree retired may call this.
pub(crate) fn defer(run: &RunFile, opened: &Opened) -> fastgate_diag::Result<Option<u64>> {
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
    let hook_ms = fastgate_base::time::millis(started.elapsed());
    fence(run, &mut lease)?;
    Ok(Some(hook_ms))
}

fn reserve_retirement(run: &RunFile, lease: &mut Lease) -> fastgate_diag::Result<bool> {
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

fn finish_hook(run: &RunFile, opened: &Opened, lease: &mut Lease) -> fastgate_diag::Result<()> {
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

fn fence(run: &RunFile, lease: &mut Lease) -> fastgate_diag::Result<()> {
    let _width = case_width(run)?;
    let mut conn = registered_management(run, lease.shard, &mut CopyTimings::default())?;
    // The separate retirement slot is already reserved above. No capacity is released until
    // the database rejects connections and all existing backends have gone.
    crate::access::change(run, lease, &mut conn, true, true)
}
