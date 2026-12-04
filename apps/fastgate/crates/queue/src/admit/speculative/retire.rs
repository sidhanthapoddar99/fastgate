//! Mark the exact grant before stopping its kernel-owned process tree.

use super::refuse;
use crate::model::{Registration, Ticket};
use crate::scope::{Slice, SliceOwnership};
use crate::store::{LaunchRecord, Store};
use fastgate_diag::Result;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags};
use std::io::{self, Write};
use std::time::{Duration, Instant};

pub(super) const LIMIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(2);

pub(super) fn mark(
    store: &Store,
    until: Instant,
    exact: Option<&Registration>,
) -> Result<Vec<Registration>> {
    let _admission = store.admission_until(until)?;
    let (waiting, granted) = store.speculative_entries()?;
    let selected = |ticket: &Ticket| exact.is_none_or(|id| &ticket.registration() == id);
    for ticket in waiting.iter().filter(|ticket| selected(ticket)) {
        mark_ticket(store, &ticket.registration(), exact.is_none())?;
    }
    let mut marked = Vec::new();
    for ticket in granted.iter().filter(|ticket| selected(ticket)) {
        let registration = ticket.registration();
        mark_ticket(store, &registration, exact.is_none())?;
        if ticket.supplemental_parent().is_none() {
            marked.push(registration);
        }
    }
    Ok(marked)
}

fn mark_ticket(store: &Store, id: &Registration, foreground: bool) -> Result<()> {
    if store.cancelled(id)? {
        return Ok(());
    }
    if foreground {
        store.mark_foreground_preemption(id)
    } else {
        store.mark_cancel(&id.run, Some(id.seq))
    }
}

pub(super) fn wait_for_empty(
    store: &Store,
    until: Instant,
    marked: Vec<Registration>,
) -> Result<()> {
    crate::bounded_io::within(Some(until), || {
        for registration in marked {
            let mut dispatched = false;
            loop {
                if stopped(store, &registration, &mut dispatched)? {
                    break;
                }
                let remaining = until.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(refuse(&registration.run, "its process tree did not retire"));
                }
                std::thread::sleep(remaining.min(POLL));
            }
        }
        Ok(())
    })
}

pub(super) fn revoked(store: &Store, id: &Registration) -> Result<bool> {
    if !store.cancelled(id)? {
        return Ok(false);
    }
    let record = store.registered_launch(id)?;
    if record.before_launch() || store.settled_unstarted_ack(id, &record)?.is_some() {
        return Ok(true);
    }
    match owned_slice(&record).map_err(|why| refuse(&id.run, &why))? {
        Some((slice, pin)) => crate::store::populated_owned(&slice.dir(), &pin)
            .map(|populated| !populated)
            .map_err(|why| refuse(&id.run, &why)),
        None => Ok(matches!(
            record.slice_ownership,
            SliceOwnership::Owned { .. }
        )),
    }
}

fn stopped(store: &Store, id: &Registration, dispatched: &mut bool) -> Result<bool> {
    let Some(current) = store.read_lease(&store.lease_path(&id.run))? else {
        // Queue retirement does not remove a lease until the owned tree has gone.
        return Ok(true);
    };
    if current.ticket.registration() != *id {
        return Ok(true);
    }
    let record = store.registered_launch(id)?;
    // The cancel mark fences a pristine grant. An attempted launch also needs the
    // exact unstarted retirement recorded by the launcher and the monitor cleared.
    if record.before_launch() || store.settled_unstarted_ack(id, &record)?.is_some() {
        return Ok(true);
    }
    match owned_slice(&record).map_err(|why| refuse(&id.run, &why))? {
        Some((slice, pin)) => {
            if !crate::store::populated_owned(&slice.dir(), &pin)
                .map_err(|why| refuse(&id.run, &why))?
            {
                return Ok(true);
            }
            if !*dispatched {
                dispatch(&record, &slice, &pin).map_err(|why| refuse(&id.run, &why))?;
                *dispatched = true;
            }
            Ok(false)
        }
        None => Ok(matches!(
            record.slice_ownership,
            SliceOwnership::Owned { .. }
        )),
    }
}

fn owned_slice(record: &LaunchRecord) -> std::result::Result<Option<(Slice, OwnedFd)>, String> {
    if !matches!(record.slice_ownership, SliceOwnership::Owned { .. }) {
        return Ok(None);
    }
    let slice = record
        .slice_dir
        .as_deref()
        .and_then(Slice::from_dir)
        .filter(|slice| record.slice.as_deref() == Some(slice.name.as_str()))
        .ok_or("the speculative lease has no recorded scope")?;
    let pin = record
        .slice_ownership
        .pin_if_present(&slice.dir())
        .map_err(|why| why.to_string())?;
    Ok(pin.map(|pin| (slice, pin)))
}

fn dispatch(
    record: &LaunchRecord,
    slice: &Slice,
    group: &OwnedFd,
) -> std::result::Result<(), String> {
    // Killing through the pinned descriptor reaches nested compiler scopes without
    // a process-list race. Some kernels and user managers do not delegate it.
    if kill(group).is_ok() || !crate::store::populated_owned(&slice.dir(), group)? {
        return Ok(());
    }
    if let Some((pid, started)) = record.supervisor
        && crate::machine::procs::signal_pinned(pid, started)?
    {
        return Ok(());
    }
    slice
        .stop_owned(&record.slice_ownership, false)
        .map_err(|why| why.to_string())
}

fn kill(group: &OwnedFd) -> io::Result<()> {
    let flags = OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let file = fs::openat(group, "cgroup.kill", flags, Mode::empty())?;
    std::fs::File::from(file).write_all(b"1")
}
