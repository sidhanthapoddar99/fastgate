//! Drop a copy only once its borrower has finished, keeping failed cleanups retryable.
use super::*;

/// Clean up after an open that failed, and return its error with the cleanup's added.
pub(super) fn after_failed_open(
    rf: &RunFile,
    lease: &Lease,
    bound: Option<&Bound>,
    e: Box<Diagnostic>,
    stop: Option<&AtomicBool>,
) -> Box<Diagnostic> {
    if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
        return e;
    }
    let first = clean(rf, lease, bound, stop).result;
    let again = || clean(rf, lease, bound, stop).result;
    let Some((c, true)) = super::once_more(rf, first, again) else {
        return e;
    };
    (*e).note(format!("and its copy is not cleaned up yet: {}", c.cause))
        .boxed()
}

/// Clean up the copy of `lease`: `before-drop`, the drop, then the lease.
pub fn cleanup(rf: &RunFile, lease: &Lease) -> Cleaned {
    cleanup_with_stop(rf, lease, None)
}

pub(crate) fn cleanup_with_stop(rf: &RunFile, lease: &Lease, stop: Option<&AtomicBool>) -> Cleaned {
    let hooked = rf
        .before_drop
        .as_ref()
        .filter(|hook| !lease.before_drop_done && hook.matches(lease.case.as_deref()));
    let whole = match hooked.map(|_| crate::withheld::restored(rf, std::env::vars_os())) {
        Some(Err(notes)) => {
            let e = super::hook_error("before-drop", &urls(rf, lease), notes);
            return clean_without_sql(Err(e));
        }
        Some(Ok(whole)) => whole,
        None => std::borrow::Cow::Borrowed(rf),
    };
    let bound = bound_for(&whole, &urls(rf, lease), lease).ok();
    clean(&whole, lease, bound.as_ref(), stop)
}

fn clean(rf: &RunFile, lease: &Lease, bound: Option<&Bound>, stop: Option<&AtomicBool>) -> Cleaned {
    let lock = copy_lock(rf, &lease.name);
    let result = lock.and_then(|held| {
        let record = Lease::path(&rf.cases_dir, &lease.name);
        if record
            .try_exists()
            .map_err(|e| crate::server::state_error(&record, "read", &e))?
        {
            let lease = Lease::read(&record)?;
            if lease.hook_in_flight {
                return Err(hook_may_be_borrowing());
            }
            let cleaned = clean_locked(rf, lease, bound, stop);
            drop(held);
            return Ok(cleaned);
        }
        Ok(clean_without_sql(Ok(())))
    });
    result.unwrap_or_else(|e| clean_without_sql(Err(e)))
}

fn clean_without_sql(result: fastgate_diag::Result<()>) -> Cleaned {
    Cleaned {
        before_drop_ms: 0,
        drop_ms: 0,
        drop_timings: DropTimings::default(),
        result,
    }
}

pub(super) fn clean_locked(
    rf: &RunFile,
    mut lease: Lease,
    bound: Option<&Bound>,
    stop: Option<&AtomicBool>,
) -> Cleaned {
    let mut cleaned = clean_without_sql(Ok(()));
    cleaned.result = drop_locked(rf, &mut lease, bound, stop, &mut cleaned);
    cleaned
}

fn drop_locked(
    rf: &RunFile,
    lease: &mut Lease,
    bound: Option<&Bound>,
    stop: Option<&AtomicBool>,
    cleaned: &mut Cleaned,
) -> fastgate_diag::Result<()> {
    let copy = lease.copy(rf);
    let hook = bound
        .zip(rf.before_drop.as_ref())
        .filter(|(_, hook)| !lease.before_drop_done && hook.matches(lease.case.as_deref()));
    let mut width = if hook.is_some() && !lease.online() {
        case_width(rf)?
    } else {
        None
    };
    let timings = &mut cleaned.drop_timings;
    let connect = |shard, timings: &mut DropTimings| {
        elapsed(&mut timings.management_connect_us, || management(rf, shard))
    };
    let mut mgmt = connect(lease.shard, timings)?;
    let started = Instant::now();
    let inside = crate::server::target(rf.ports[lease.shard], &rf.password, &copy.name);
    let disposable = || crate::server::dedicated(&rf.server_dir());
    // A prepared transaction keeps its locks, which the hook would wait on, and no forced drop
    // ends it, so it goes first, the copy taking connections again if it was fenced. Without one
    // the hook gets its turn as before, and the drop checks the copy's ownership again.
    // Only a hook or a fenced copy needs it now; the drop ends the rest itself.
    let gids = if hook.is_some() || !lease.online() {
        copy::prepared(&mut mgmt, &copy)?
    } else {
        Vec::new()
    };
    if !gids.is_empty() {
        if !lease.online() && width.is_none() {
            drop(mgmt);
            width = case_width(rf)?;
            mgmt = connect(lease.shard, timings)?;
        }
        connect_for_cleanup(rf, lease, &mut mgmt)?;
        copy::release_prepared(&mut mgmt, &copy, &gids, (&inside, &disposable))?;
    }
    if let Some((bound, hook)) = hook
        && copy::published(&mut mgmt, &copy)?
    {
        connect_for_cleanup(rf, lease, &mut mgmt)?;
        drop(width);
        drop(mgmt);
        let before = before_drop(rf, &urls(rf, lease), bound, lease, hook, stop);
        cleaned.before_drop_ms = fastgate_base::time::millis(started.elapsed());
        before?;
        mgmt = connect(lease.shard, timings)?;
    } else {
        drop(width);
    }
    let room = lease.has_room().then_some(rf.connection_limit);
    drop_copy(rf, (&copy, room, &inside), mgmt, cleaned)
}

fn drop_copy(
    rf: &RunFile,
    (copy, room, inside): (&copy::Copy, Option<u32>, &crate::wire::Target),
    mut mgmt: Conn,
    cleaned: &mut Cleaned,
) -> fastgate_diag::Result<()> {
    let timings = &mut cleaned.drop_timings;
    let dropping = Instant::now();
    let disposable = || crate::server::dedicated(&rf.server_dir());
    let on: (_, &dyn Fn() -> bool) = (Some(inside), &disposable);
    let dropped = copy::drop_timed(&mut mgmt, copy, room, on, timings);
    cleaned.drop_ms =
        (dropping.elapsed().as_micros() as u64 + timings.management_connect_us) / 1000;
    if let Err(e) = dropped {
        // The next try may give the room on.
        let _ = capacity::leave_room(mgmt);
        return Err(e);
    }
    // A session that reserved for its whole run hands the case's room on with the lease, so the
    // connection that the room paid for leaves it first.
    let mut mgmt = match capacity::per_case(rf) {
        true => Some(mgmt),
        false => capacity::leave_room(mgmt).map(|()| None)?,
    };
    elapsed(&mut timings.lease_remove_us, || {
        retire_lease(rf, &copy.name)
    })?;
    mgmt.as_mut()
        .map_or(Ok(()), |mgmt| capacity::give_back(rf, mgmt))
}

pub(super) fn before_drop(
    rf: &RunFile,
    urls: &Urls,
    bound: &Bound,
    lease: &mut Lease,
    hook: &crate::spec::Hook,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<()> {
    setup::invoke(rf, urls, bound, lease, hook, "before-drop", stop)?;
    lease.before_drop_done = true;
    lease.write(&rf.cases_dir)
}

fn connect_for_cleanup(
    rf: &RunFile,
    lease: &mut Lease,
    management: &mut Conn,
) -> fastgate_diag::Result<()> {
    if lease.online() {
        return Ok(());
    }
    let retiring = rf.closing_path().is_file();
    if lease.transition == Some(Transition::Parking) {
        crate::access::change(rf, lease, management, true, retiring)?;
    }
    crate::access::change(rf, lease, management, false, retiring)
}

/// Clean up every copy the run of `rf` still leases. Returns the copies cleaned and the failures.
pub(crate) fn cleanup_all(
    rf: &RunFile,
    available: &[usize],
    borrowers: crate::Borrowers<'_>,
) -> (Vec<String>, Vec<Diagnostic>) {
    let paths = match crate::lease::list(&rf.cases_dir) {
        Ok(p) => p,
        Err(e) => return (Vec::new(), vec![*e]),
    };
    let mut cleaned = Vec::new();
    let mut failures = Vec::new();
    for path in paths {
        match Lease::read(&path).and_then(|lease| recover(rf, lease, available, borrowers)) {
            Ok(name) => cleaned.push(name),
            Err(e) => failures.push(*e),
        }
    }
    (cleaned, failures)
}

fn recover(
    rf: &RunFile,
    mut lease: Lease,
    available: &[usize],
    borrowers: crate::Borrowers<'_>,
) -> fastgate_diag::Result<String> {
    if lease.hook_in_flight {
        let retired = rf
            .worker_scope
            .as_ref()
            .is_some_and(|scope| borrowers.proof(scope) == fastgate_queue::TreeState::Exited);
        if !retired {
            return Err(hook_may_be_borrowing());
        }
        lease.hook_in_flight = false;
        lease.write(&rf.cases_dir)?;
    }
    if lease.shard >= rf.ports.len()
        || crate::ident::run_of_copy(&lease.name) != Some(rf.run.as_str())
    {
        return Err(
            Diagnostic::error(&code::DROP_FAILED, "the copy lease does not match the run").boxed(),
        );
    }
    if available.contains(&lease.shard) {
        cleanup(rf, &lease).result?;
    } else {
        // Docker confirmed this shard is absent. Its old port is never contacted.
        Lease::remove(&rf.cases_dir, &lease.name)?;
    }
    Ok(lease.name)
}

fn hook_may_be_borrowing() -> Box<Diagnostic> {
    Diagnostic::error(
        &code::DROP_FAILED,
        "the fixture worker did not acknowledge its hook and its queue scope has not been verified retired",
    ).boxed()
}
