//! Lease the name and reserve capacity before issuing SQL for a fresh copy.
use super::*;

/// Write a lease, then create its copy; a taken name loses its lease and a new one is drawn.
pub(super) fn lease_and_create(
    rf: &RunFile,
    case: Option<&str>,
    by: By,
    owner_pid: u32,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Lease> {
    let shared = rf.shared_shards;
    let isolated = rf
        .createdb_cases
        .iter()
        .position(|id| Some(id.as_str()) == case);
    let _admitted = elapsed(&mut timings.admission_us, || admitted(rf))?;
    if isolated.is_none()
        && let Some(lease) = pool::borrow(rf, shared, case, by, owner_pid, timings)?
    {
        return Ok(lease);
    }
    draw_copy(rf, isolated, case, by, owner_pid, timings)
}

fn draw_copy(
    rf: &RunFile,
    isolated: Option<usize>,
    case: Option<&str>,
    by: By,
    owner_pid: u32,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Lease> {
    let shard = match isolated {
        Some(index) => rf.shared_shards + index,
        None => pick_shared_shard(rf.shared_shards)?,
    };
    let defer_rename = rf
        .before_rename
        .as_ref()
        .is_some_and(|hook| hook.matches(case));
    for _ in 0..copy::DRAWS {
        let planned =
            copy::plan_with(&rf.run, rf.schemas.len(), |name| Ok(rf.copy_password(name)))?;
        let lease = Lease::new(&planned, shard, case, by, owner_pid);
        if !reserve_case(rf, &lease, timings)? {
            continue;
        }
        let options = copy::Options {
            limit: Some(rf.connection_limit),
            createdb: isolated.is_some(),
            standby: false,
            defer_rename,
            in_room: lease.has_room(),
        };
        if create_reserved(rf, &lease, &planned, options, timings)? {
            return Ok(lease);
        }
    }
    Err(copy::all_taken())
}

pub(super) fn create_reserved(
    rf: &RunFile,
    lease: &Lease,
    planned: &copy::Copy,
    options: copy::Options,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<bool> {
    let shard = lease.shard;
    let mut mgmt = reserve_connections(rf, lease, timings)?;
    let target = |d: &str| rf.target(shard, d);
    match copy::create_with_options(
        &mut mgmt,
        &target,
        &rf.template,
        &rf.schemas,
        planned,
        options,
        timings,
    ) {
        // The case may use every connection of its room from here on.
        Ok(Created::Made) => match capacity::leave_room(mgmt) {
            Ok(()) => Ok(true),
            Err(e) => {
                discard(rf, lease, None, planned);
                Err(e)
            }
        },
        Ok(Created::Taken) => {
            capacity::give_back(rf, &mut mgmt)?;
            drop(mgmt);
            retire_lease(rf, &lease.name).map(|()| false)
        }
        Err(e) => {
            discard(rf, lease, Some(mgmt), planned);
            Err(e)
        }
    }
}

/// Drops a copy whose creation failed after its room was charged, and gives the room back. The
/// creation's own connection may be what failed, so a failed step drops its connection and the
/// next opens a new one. The room goes on with the lease where the session reserved for its whole
/// run, so there the drop's connection leaves it first.
fn discard(rf: &RunFile, lease: &Lease, held: Option<Conn>, planned: &copy::Copy) {
    let shard = lease.shard;
    let room = lease.has_room().then_some(rf.connection_limit);
    let gives_back = capacity::per_case(rf);
    let conn = std::cell::RefCell::new(held);
    let with_conn = |work: &dyn Fn(&mut Conn) -> fastgate_diag::Result<()>| {
        let mut slot = conn.borrow_mut();
        let open = match slot.take() {
            Some(open) => open,
            None => management(rf, shard)?,
        };
        let open = slot.insert(open);
        let done = work(open);
        let left = match slot.take_if(|_| done.is_err() || !gives_back) {
            Some(open) => capacity::leave_room(open),
            None => Ok(()),
        };
        done.and(left)
    };
    discard_with(
        rf,
        &lease.name,
        || with_conn(&|open| copy::drop_unused(open, planned, room)),
        || match gives_back {
            true => with_conn(&|open| capacity::give_back(rf, open)),
            false => Ok(()),
        },
    );
}

/// The drop is tried again, since a drop proves what it removes, and once it is proved the lease
/// goes, so no later cleanup returns the room again. The room goes back once: a reply lost after
/// the server took it may mean it went back already, and a second return would give away a
/// sibling's room; the run's end removes what it still holds. A drop or a return that fails
/// strands the session.
fn discard_with(
    rf: &RunFile,
    name: &str,
    mut drop_copy: impl FnMut() -> fastgate_diag::Result<()>,
    give_back: impl FnOnce() -> fastgate_diag::Result<()>,
) {
    let first = drop_copy();
    if super::once_more(rf, first, &mut drop_copy).is_some_and(|(_, stranded)| stranded) {
        return;
    }
    let _ = retire_lease(rf, name);
    if give_back().is_err() {
        super::strand(rf);
    }
}

fn reserve_connections(
    rf: &RunFile,
    lease: &Lease,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Conn> {
    let shard = lease.shard;
    // The connection is let go between two tries, because the server has few for its broker.
    capacity::when_free(rf.within.as_ref(), || {
        let mut mgmt = registered_management(rf, shard, timings)?;
        capacity::take(rf, &mut mgmt, lease.has_room()).map(|()| mgmt)
    })
    .or_else(|error| {
        retire_lease(rf, &lease.name)?;
        Err(error)
    })
}

pub(super) fn registered_management(
    rf: &RunFile,
    shard: usize,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Conn> {
    let mut connection = elapsed(&mut timings.management_connect_us, || management(rf, shard))?;
    let registered = elapsed(&mut timings.admission_us, || {
        crate::records::has_registration(&mut connection, &rf.run, &rf.queue_run)
            .map_err(|e| crate::server::sql_error("verify the run's active reservation", &e))
    })?;
    if registered {
        Ok(connection)
    } else {
        Err(ended_run(rf))
    }
}

fn reserve_case(
    rf: &RunFile,
    lease: &Lease,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<bool> {
    let _held = elapsed(&mut timings.admission_us, || case_width(rf))?;
    elapsed(&mut timings.admission_us, || check_width(rf, false))?;
    if lease.shard >= rf.shared_shards {
        for path in crate::lease::list(&rf.cases_dir)? {
            if Lease::read(&path)?.shard == lease.shard {
                return Err(Diagnostic::error(
                    &code::SERVER_FULL,
                    "the CREATEDB case's isolated shard already has a copy",
                )
                .boxed());
            }
        }
    }
    elapsed(&mut timings.lease_write_us, || lease.reserve(&rf.cases_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::{Stranded, Within};

    /// A port nothing listens on, so every connection to it is refused at once.
    fn closed_port() -> u16 {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        listener.local_addr().expect("address").port()
    }

    /// A run whose session can be stranded, with the lease of one planned copy written down.
    fn leased(dir: &std::path::Path) -> (RunFile, Stranded, Lease, copy::Copy) {
        let mut rf = RunFile::fixture(dir);
        let stranded = Stranded::default();
        rf.within = Some(Within {
            env: fastgate_base::env::LaunchEnv::default(),
            until: Instant::now(),
            stranded: stranded.clone(),
        });
        let planned = copy::plan_with(&rf.run, 1, |_| Ok("pw".into())).expect("plan");
        let lease = Lease::new(&planned, 0, None, By::Handout, std::process::id());
        std::fs::create_dir_all(&rf.cases_dir).expect("cases");
        lease.write(&rf.cases_dir).expect("lease");
        (rf, stranded, lease, planned)
    }

    fn leases(rf: &RunFile) -> usize {
        crate::lease::list(&rf.cases_dir).expect("leases").len()
    }

    #[test]
    fn a_creation_whose_cleanup_cannot_reach_the_server_strands_its_session() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut rf, stranded, lease, planned) = leased(dir.path());
        rf.ports = vec![closed_port()];
        discard(&rf, &lease, None, &planned);
        assert_eq!(leases(&rf), 1, "a copy that may be left keeps its lease");
        assert!(stranded.is_set(), "the session gives no more copies");
    }

    /// The room's return is unsure, so it is not tried again, here or by the run's close: once the
    /// drop is proved, the lease that a close would clean up again is gone.
    #[test]
    fn a_room_whose_return_may_have_landed_is_never_returned_twice() {
        let dir = tempfile::tempdir().expect("dir");
        let (rf, stranded, lease, _) = leased(dir.path());
        let lost = || Err(Diagnostic::error(&code::COPY_FAILED, "reply lost").boxed());
        let (drops, returns) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let drop_copy = || {
            drops.set(drops.get() + 1);
            if drops.get() == 1 { lost() } else { Ok(()) }
        };
        let give_back = || {
            returns.set(returns.get() + 1);
            lost()
        };
        discard_with(&rf, &lease.name, drop_copy, give_back);
        assert_eq!(
            (drops.get(), returns.get()),
            (2, 1),
            "the drop again, the room once"
        );
        assert_eq!(
            leases(&rf),
            0,
            "no lease is left for the close to return again"
        );
        assert!(stranded.is_set(), "an unsure room strands the session");
    }
}
