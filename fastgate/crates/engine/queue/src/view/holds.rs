use fastgate_base::RunId;
use fastgate_schedule::model::{LockMode, Ticket};
use fastgate_schedule::schedule::{Live, Reason, machine_charge};

/// Live grants using the named resource. The plan can also offer room to
/// earlier tickets, and the reserve can protect some of what these grants use.
pub(super) fn holding(t: &Ticket, reason: &Reason, leases: &[Live]) -> Vec<RunId> {
    let parent = t.allocation_parent();
    leases
        .iter()
        .filter(|live| {
            let peer = &live.lease.ticket;
            let machine = || machine_charge(peer, leases);
            let same_budget = || match parent {
                Some(parent) => peer.allocation_parent() == Some(parent),
                None => machine(),
            };
            match reason {
                Reason::Threads { .. } | Reason::Narrow { .. } => {
                    same_budget() && live.charged_threads() > 0
                }
                Reason::Memory { .. } | Reason::Floor { .. } => same_budget() && live.charged() > 0,
                Reason::ShareThreads { .. } | Reason::ShareMemory { .. } => {
                    peer.who.project == t.who.project && !peer.ask.claims_only()
                }
                Reason::Cgroup { dir, .. } => {
                    machine()
                        && (peer.bounds.contains(dir)
                            || live
                                .slice
                                .as_ref()
                                .is_some_and(|slice| slice.starts_with(dir)))
                }
                Reason::Lock { name } => {
                    let asked = t.ask.locks.get(name);
                    peer.ask.locks.get(name).is_some_and(|held| {
                        asked == Some(&LockMode::Exclusive) || *held == LockMode::Exclusive
                    })
                }
                Reason::Slot { name, .. } => peer
                    .ask
                    .slots
                    .get(name)
                    .is_some_and(|slot| slot.taken(live.lease.grant.threads) > 0),
                Reason::RunsAlone => !peer.ask.claims_only(),
                Reason::BehindAlone { run } | Reason::Builds { run } => peer.run == *run,
                _ => false,
            }
        })
        .map(|live| live.lease.ticket.run.clone())
        .collect()
}
