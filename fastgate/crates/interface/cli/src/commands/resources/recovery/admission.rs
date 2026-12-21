//! A blocked ticket can be the only caller able to collect an idle
//! service or an abandoned copy. Never release a service it needs.
use super::{Entry, Home, Report, Store, fault};
use fastgate_schedule::{model::Ticket, schedule::Reason};

pub(in crate::commands) fn for_admission(
    store: &Store,
    home: &Home,
    ticket: &Ticket,
    reason: &Reason,
) -> fastgate_diag::Result<bool> {
    match reason {
        Reason::Memory { .. }
        | Reason::ShareMemory { .. }
        | Reason::Floor { .. }
        | Reason::Cgroup { .. } => {}
        Reason::Slot { name, .. } if name.starts_with("resource:") => {}
        _ => return Ok(false),
    }
    let root = home
        .root()
        .to_str()
        .ok_or_else(|| fault("cannot identify resource home").boxed())?;
    let records = store.abandoned_services_for(&Entry::home_prefix(root), |lease| {
        let other = &lease.ticket;
        if lease.kept_service() && ticket.ask.shared_memory.contains_key(other.run.as_str()) {
            return false;
        }
        match reason {
            Reason::Slot { name, .. } => other.ask.slots.contains_key(name),
            Reason::ShareMemory { .. } => other.who.project == ticket.who.project,
            Reason::Cgroup { dir, .. } => other.bounds.contains(dir),
            _ => true,
        }
    })?;
    let mut report = Report {
        automatic: true,
        pressure: true,
        ..Default::default()
    };
    report.process(store, root, records, true)?;
    if report.rows.iter().any(|row| row.state == "retired") {
        return Ok(true);
    }
    match report.errors.into_iter().next() {
        Some(error) => Err(error.boxed()),
        None => Ok(false),
    }
}
