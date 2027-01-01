//! A blocked ticket can be the only caller able to collect an idle
//! service or an abandoned copy. Never release a service it needs.
use super::{Entry, Home, Report, Retired, Store, fault, stuck::Stuck};
use fastgate_diag::{Diagnostic, Severity, codes::queue::COMMAND_NOT_RUN};
use fastgate_queue::NotEnded;
use fastgate_resources::Phase;
use fastgate_schedule::model::{Registration, Ticket};
use fastgate_schedule::schedule::Reason;
use std::collections::BTreeSet;

/// Whether the one automatic retry of `entry` failed, so later runs leave it alone.
fn used_up(entry: &Entry) -> bool {
    let stop = entry.stop.as_ref();
    stop.is_some_and(|stop| stop.retried && matches!(stop.phase, Phase::Ready { .. }))
}

impl Report {
    /// Whether a run that waits tries `entry` although its retry is used up, as `resources gc` does.
    pub(super) fn tries_again(&self, entry: &Entry) -> bool {
        self.pressure && used_up(entry)
    }

    /// Whether the run that waits already tried every stop of `owner` in vain. Another try would only
    /// fail again, and hold up everybody else for a moment. Its copies still end with their service.
    pub(super) fn gave_up(
        &mut self,
        root: &str,
        owner: &Registration,
        keys: &BTreeSet<String>,
    ) -> bool {
        if self.not_ended.is_empty() {
            return false;
        }
        let failed = |key: &String| {
            let entry = Entry::decode(key, root, owner.run.as_str(), owner.seq);
            let entry = entry.ok()?.filter(used_up)?;
            let error = self.not_ended.get(entry.token.as_str())?.clone();
            Some((entry, error))
        };
        let Some(failed) = keys.iter().map(failed).collect::<Option<Vec<_>>>() else {
            return false;
        };
        let ends =
            |entry: &Entry| fastgate_run::session::ends_with_its_service(root.as_ref(), entry);
        let copies = failed.into_iter().filter(|(entry, _)| ends(entry));
        self.stuck.extend(copies.map(|(entry, error)| Stuck {
            owner: owner.clone(),
            entry,
            row: None,
            error,
        }));
        true
    }

    /// Ends `entry`, and says whether nothing was killed. A run that waits remembers what failed, and
    /// tries it no more once its retry is used up too.
    pub(super) fn stop(
        &mut self,
        root: &str,
        entry: &Entry,
        retired: &Retired<'_>,
    ) -> fastgate_diag::Result<bool> {
        let token = entry.token.as_str();
        if let Some(error) = self.not_ended.get(token).filter(|_| used_up(entry)) {
            return Err(error.clone().boxed());
        }
        let ended = self.retire(root, entry, retired);
        let began = self.began.take();
        ended.map_err(|why| {
            let error = why.error(&COMMAND_NOT_RUN, |why| {
                format!("resource {} remains charged: {why}", entry.name)
            });
            if self.pressure && began {
                let told = Diagnostic {
                    severity: Severity::Warning,
                    ..error.clone()
                };
                let told = told.about(format!("service {}", entry.name));
                let told = told.note("`fastgate resources gc` tries it again");
                self.not_ended.insert(token.to_owned(), told);
            }
            error.boxed()
        })
    }
}

pub(in crate::commands) fn for_admission(
    store: &Store,
    home: &Home,
    ticket: &Ticket,
    reason: &Reason,
    not_ended: &mut NotEnded,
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
        not_ended: std::mem::take(not_ended),
        ..Default::default()
    };
    let done = report.each(store, root, records, true, check);
    *not_ended = std::mem::take(&mut report.not_ended);
    done?;
    // A failed stop still owns its charge. Another run returning
    // its own grant can still make room for this ticket.
    Ok(report.returned)
}
