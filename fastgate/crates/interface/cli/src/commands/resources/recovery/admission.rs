//! A blocked ticket can be the only caller able to collect an idle
//! service or an abandoned copy. Never release a service it needs.
use super::{Entry, Home, Report, Store, fault};
use fastgate_schedule::{model::Ticket, schedule::Reason};

pub(in crate::commands) fn for_admission(
    store: &Store,
    home: &Home,
    ticket: &Ticket,
    reason: &Reason,
    check: &dyn Fn() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<bool> {
    match reason {
        Reason::Memory { .. }
        | Reason::ShareMemory { .. }
        | Reason::Floor { .. }
        | Reason::Cgroup { .. } => {}
        Reason::Slot { .. }
        | Reason::Threads { .. }
        | Reason::Narrow { .. }
        | Reason::ShareThreads { .. }
        | Reason::Lock { .. }
        | Reason::RunsAlone
        | Reason::BehindAlone { .. } => {}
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
            Reason::Threads { .. } | Reason::Narrow { .. } | Reason::RunsAlone => {
                lease.grant.threads > 0
            }
            Reason::ShareThreads { .. } => {
                lease.grant.threads > 0 && other.who.project == ticket.who.project
            }
            Reason::BehindAlone { run } => &other.run == run,
            Reason::Lock { name } => other.ask.locks.contains_key(name),
            Reason::ShareMemory { checkout, .. } => {
                other.who.project == ticket.who.project
                    && (!checkout || other.who.worktree == ticket.who.worktree)
            }
            Reason::Cgroup { dir, .. } => other.bounds.contains(dir),
            _ => true,
        }
    })?;
    let mut report = Report {
        automatic: true,
        pressure: true,
        ..Default::default()
    };
    report.process(store, root, records, true, check)?;
    // A failed stop still owns its charge. Another run returning
    // its own grant can still make room for this ticket.
    Ok(report.returned)
}
