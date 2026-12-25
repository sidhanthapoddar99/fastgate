//! Reserves room for a run's services before launch. The queue charges the original grant even
//! when the runner gives part of it to external processes.
use super::funding::Budget;
use crate::frame::spec::Failure;
use crate::frame::worker::DatabaseWork;
use fastgate_queue::Lease;
use fastgate_run::contract::Filter;
use fastgate_schedule::Request;
use fastgate_workspace::config::Loaded;

pub(in crate::commands) fn require_room(
    loaded: &Loaded,
    selection: &[String],
    filter: Option<&Filter>,
    _checkers: bool,
    _history: Option<&fastgate_queue::history::WorkloadHistory>,
    request: &mut Request,
    queue: &fastgate_queue::Queue,
) -> Result<u64, Failure> {
    let budget = Budget::selected(loaded, selection, filter)?;
    budget.require(loaded, request, queue, 0)?;
    Ok(0)
}

pub(in crate::commands) fn reserve(
    loaded: &Loaded,
    selection: &[String],
    filter: Option<&Filter>,
    _checkers: bool,
    _runner: u64,
    lease: &mut Lease,
) -> Result<Option<DatabaseWork>, Failure> {
    let containers = Budget::selected(loaded, selection, filter)?;
    let services = containers.fit_after(lease.memory(), 0)?;
    lease.reserve_copies(services)?;
    Ok(None)
}
