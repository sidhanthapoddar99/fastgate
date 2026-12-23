//! Whether a project is in use now, so nothing of it may go.

use crate::holds;
use fastgate_diag::Result;
use fastgate_queue::store::Scan;
use fastgate_store::{Area, Home, ProjectId, logs::started};
use std::path::Path;

/// The machine's queue as it is now.
pub(crate) struct Queue(Scan);

impl Queue {
    pub(crate) fn now(home: &Home) -> Result<Self> {
        let queue = fastgate_queue::Store::existing(&home.path(Area::Queue))?;
        let scan = queue.map(|queue| queue.scan()).transpose()?;
        Ok(Self(scan.unwrap_or_default()))
    }

    /// A queue that holds nothing, so a test does not look at the account's own.
    #[cfg(test)]
    pub(crate) fn idle() -> Self {
        Self(Scan::default())
    }

    /// Why `project` may not be removed from `home` now.
    pub(crate) fn uses(&self, home: &Home, project: &ProjectId) -> Option<String> {
        let Self(scan) = self;
        // It may be a run of any project.
        if let Some(entry) = scan.damaged.first() {
            return Some(format!("the queue entry {} can not be read", entry.run));
        }
        let held = scan.leases.iter();
        let held = held.map(|it| (&it.lease.ticket.who, it.lease.kept_service()));
        let waiting = scan.tickets.iter().chain(&scan.stalled);
        let mut all = held.chain(waiting.map(|ticket| (&ticket.who, false)));
        let ours = all.find(|(who, _)| {
            // A record of an older fastgate does not say its home, so it may be this one.
            let here = who.home.as_ref().is_none_or(|of| same(of, home.root()));
            here && who.project == project.as_str()
        });
        if let Some((who, is_service)) = ours {
            let target = &who.target;
            return Some(match is_service {
                true => format!("its service {target} still runs"),
                false => format!("its run of {target} is alive"),
            });
        }
        // A run asks the queue only once it knows what to start, and says before that it began.
        match started::any_runs(&holds::folder(home, Area::Logs, project)) {
            Ok(false) => None,
            Ok(true) => Some("a run of it is alive".to_owned()),
            Err(e) => Some(format!("its logs can not be looked at: {e}")),
        }
    }
}

fn same(named: &str, home: &Path) -> bool {
    let real = fastgate_base::path::canonical(named);
    real.map_or_else(|_| Path::new(named) == home, |named| named == home)
}
