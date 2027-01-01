//! Give an independently capped service its own recoverable registration.
//! The caller holds the generation lock until the first receipt is durable.
//! Only the original allowance transfers. There is no new CPU or slot grant.
use super::{Lease, Liveness, Registration, Result, Store, liveness, unknown};
use crate::store::{Admission, LeaseFile};
use fastgate_base::RunId;
use fastgate_schedule::model;

pub struct KeptService<'a> {
    store: &'a Store,
    owner: Registration,
    _file: LeaseFile,
    initial: Option<String>,
    fixed: Option<bool>,
}

impl KeptService<'_> {
    pub fn registration(&self) -> &Registration {
        &self.owner
    }

    /// Receipt found when this owner was locked. Each change below compares
    /// the durable predecessor again, including when it expects no receipt.
    pub fn initial(&self) -> Option<&str> {
        self.initial.as_deref()
    }

    pub fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<()> {
        self.change_with_containers(old, new, None)
    }

    pub fn change_with_containers(
        &self,
        old: Option<&str>,
        new: Option<&str>,
        containers: Option<&[String]>,
    ) -> Result<()> {
        self.store.update_services(&self.owner, false, |record| {
            record.service_fixed = self.fixed;
            if let Some(ids) = containers {
                record.containers = Some(ids.to_vec());
            } else if new.is_none() {
                record.containers = None;
            }
            let keys = &mut record.external_services;
            if keys.len() != usize::from(old.is_some())
                || old.is_some_and(|key| !keys.remove(key))
                || new.is_some_and(|key| key.is_empty() || !keys.insert(key.to_owned()))
                || old.is_none() && new.is_none()
            {
                return Err(unknown(&self.owner.run, "kept service receipt changed"));
            }
            Ok(())
        })
    }
}

fn same_service(lease: &model::Lease, ticket: &model::Ticket, key: &str, cost: u64) -> bool {
    let older = lease.ticket.ask.services.get(key);
    let next = ticket.ask.services.get(key);
    match (older, next) {
        (Some(a), Some(b)) => a.name == b.name && a.limit == b.limit,
        (None, Some(b)) => lease.grant.memory == b.limit,
        (Some(a), None) => a.limit == cost,
        (None, None) => lease.grant.memory == cost,
    }
}

impl Lease {
    /// Return None if another preparer or collector holds the service.
    /// Never wait for that owner under the admission lock.
    pub fn claim_kept_service(&self, key: &str) -> Result<Option<KeptService<'_>>> {
        let id = RunId::new(key)?;
        let ticket = &self.record().ticket;
        let cost = ticket
            .ask
            .shared_memory
            .get(key)
            .copied()
            .filter(|n| *n > 0)
            .ok_or_else(|| unknown(self.run(), "no allowance for this service"))?;
        self.require_reservation()?;
        let store = self.store();
        let guard = store.admission()?;
        store.registered_launch(&self.registration())?;
        if ticket.parent.is_some() || liveness(&store.lease_path(self.run())) != Liveness::Alive {
            return Err(unknown(self.run(), "missing live service borrower"));
        }
        let path = store.lease_path(&id);
        match store.lease_liveness(&path) {
            Liveness::Gone => {}
            Liveness::Dead => store.reclaim(&guard, &[path])?,
            Liveness::Alive => {
                let lease = store
                    .read_lease(&path)?
                    .ok_or_else(|| unknown(&id, "kept service disappeared"))?;
                if !lease.kept_service()
                    || !same_service(&lease, ticket, key, cost)
                    || lease.ticket.who.project != ticket.who.project
                {
                    return Err(unknown(&id, "kept service registration changed"));
                }
                return self.reclaim_kept(&guard, lease.ticket.registration(), cost);
            }
            _ => return Err(unknown(&id, "kept service is not verified")),
        }
        self.new_kept(&guard, id, cost).map(Some)
    }

    fn new_kept(&self, guard: &Admission, id: RunId, cost: u64) -> Result<KeptService<'_>> {
        let store = self.store();
        if store.state(&id)?.is_some() {
            return Err(unknown(&id, "service registration name is occupied"));
        }
        let mut ticket = self.record().ticket.clone();
        ticket.seq = store.next_seq(guard)?;
        ticket.run = id;
        ticket.who.target = "prepared resource".into();
        ticket.ask = model::Ask::none();
        let key = ticket.run.to_string();
        // Readers without live metering must see the full allowance on disk.
        let service = self.record().ticket.ask.services.get(&key);
        let cost = service.map_or(cost, |s| s.limit);
        if let Some(service) = service {
            ticket.ask.services.insert(key, service.clone());
        }
        ticket
            .ask
            .shared_memory
            .insert(ticket.run.to_string(), cost);
        ticket.cap = Default::default();
        ticket.checkout_cap = Default::default();
        ticket.disk = None;
        ticket.expected_ms = None;
        ticket.pace = None;
        ticket.builds = None;
        ticket.needs.clear();
        let owner = ticket.registration();
        let grant = model::Grant {
            start: None,
            reserve: None,
            threads: 0,
            memory: cost,
            at_ms: fastgate_base::time::now_ms(),
            order: None,
        };
        let lease = model::Lease {
            ticket,
            grant,
            kept: None,
        };
        let file = store.write_lease(guard, &lease)?;
        Ok(KeptService {
            store,
            owner,
            _file: file,
            initial: None,
            fixed: None,
        })
    }
    // The previous holder can release the file after the liveness check.
    // Keep admission until we either own the same receipt or install a successor.
    pub(super) fn reclaim_kept(
        &self,
        guard: &Admission,
        owner: Registration,
        cost: u64,
    ) -> Result<Option<KeptService<'_>>> {
        let store = self.store();
        let Some((file, mut handles)) = store.claim_service_recovery_locked(guard, &owner)? else {
            return Ok(None);
        };
        let path = store.lease_path(&owner.run);
        if handles.is_empty() {
            drop(file);
            store.reclaim(guard, &[path])?;
            return self.new_kept(guard, owner.run, cost).map(Some);
        }
        if handles.len() != 1 {
            return Err(unknown(&owner.run, "expected one kept service receipt"));
        }
        Ok(Some(KeptService {
            fixed: self
                .record()
                .ticket
                .ask
                .services
                .get(owner.run.as_str())
                .map(|s| s.fixed),
            store,
            owner,
            _file: LeaseFile::from_lock(path, file),
            initial: handles.pop_first(),
        }))
    }
}

enum Borrower {
    Clear,
    Live,
    Abandoned(Registration),
}

/// What a wait does when it could be one of a circle of runs that each wait for the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Circles {
    /// It ends at once, so the others can go on.
    Refused,
    /// It goes on until its time is over.
    Outwaited,
}

impl Store {
    /// The caller closed this generation before dropping the lock, so
    /// its pin set can only shrink. Subscribe before reading it.
    pub fn wait_for_service_return<E: From<String> + From<&'static str>>(
        &self,
        requester: &Registration,
        prefixes: (&str, &str),
        until: std::time::Instant,
        recover: &dyn Fn(&Registration) -> std::result::Result<(), E>,
        (cancelled, circles): (&dyn Fn() -> bool, Circles),
    ) -> std::result::Result<(), E> {
        use notify::{
            EventKind, Watcher,
            event::{AccessKind, AccessMode},
        };
        use std::sync::mpsc;
        let (wake, changes) = mpsc::sync_channel(1);
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if !matches!(event, Ok(event) if matches!(event.kind, EventKind::Access(kind) if kind != AccessKind::Close(AccessMode::Write))) {
                let _ = wake.try_send(());
            }
        }).map_err(|_| "cannot watch service returns")?;
        watcher
            .watch(&self.dir("leases"), crate::machine::ENTRY_WATCH)
            .map_err(|_| "cannot watch service returns")?;
        loop {
            match self.pending_copy(requester, prefixes, circles)? {
                Borrower::Clear => return Ok(()),
                Borrower::Live => {}
                Borrower::Abandoned(owner) => {
                    if cancelled() || std::time::Instant::now() >= until {
                        return Err("generation drain interrupted".into());
                    }
                    // Neither admission nor the generation lock may span a stop.
                    recover(&owner)?;
                }
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            if cancelled() || left.is_zero() {
                return Err("generation drain interrupted".into());
            }
            // A killed borrower or collector can drop a read-only lock
            // without a write notification.
            if let Err(mpsc::RecvTimeoutError::Disconnected) =
                changes.recv_timeout(left.min(std::time::Duration::from_millis(100)))
            {
                return Err("service return watch ended".into());
            }
        }
    }

    fn pending_copy(
        &self,
        requester: &Registration,
        (all, wanted): (&str, &str),
        circles: Circles,
    ) -> std::result::Result<Borrower, String> {
        let lock = self.admission().map_err(|d| d.cause)?;
        let owners = self
            .registered_services_locked(&lock)
            .map_err(|d| d.cause)?;
        let holding = owners
            .iter()
            .any(|(owner, keys)| owner == requester && keys.iter().any(|key| key.starts_with(all)));
        let mut pending = Borrower::Clear;
        for (owner, keys) in owners {
            if !keys.iter().any(|key| key.starts_with(wanted)) {
                continue;
            }
            match liveness(&self.lease_path(&owner.run)) {
                Liveness::Alive => {}
                Liveness::Dead => return Ok(Borrower::Abandoned(owner)),
                _ => return Err("cannot verify the prepared service borrower".into()),
            }
            // Runs holding copies can wait only for a later registration.
            // A cycle must have a last participant, which unwinds its pins.
            if circles == Circles::Refused
                && holding
                && owner.seq <= requester.seq
                && (owner == *requester
                    || self
                        .read_lease(&self.lease_path(&owner.run))
                        .map_err(|d| d.cause)?
                        .is_some_and(|l| {
                            l.ticket.registration() == owner && l.ticket.ask.shared_memory.len() > 1
                        }))
            {
                return Err("conflicting prepared service generations. Finish the earlier run before replacing its service".into());
            }
            pending = Borrower::Live;
        }
        Ok(pending)
    }
}
