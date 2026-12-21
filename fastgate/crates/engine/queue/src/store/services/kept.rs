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
        self.store.update_services(&self.owner, false, |record| {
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
                    || lease.grant.memory != cost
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
        ticket
            .ask
            .shared_memory
            .insert(ticket.run.to_string(), cost);
        ticket.cap = Default::default();
        ticket.checkout_cap = Default::default();
        ticket.disk = None;
        ticket.expected_ms = None;
        ticket.memory_estimate = None;
        ticket.pace = None;
        ticket.needs.clear();
        let owner = ticket.registration();
        let grant = model::Grant {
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
            store,
            owner,
            _file: LeaseFile::from_lock(path, file),
            initial: handles.pop_first(),
        }))
    }
}
