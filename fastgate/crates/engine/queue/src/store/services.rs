//! Resources outside the cgroup have an independent lifetime. Record exact identities
//! before starting them. A dead process tree alone cannot give their memory back.
use super::{LaunchRecord, Liveness, Presence, Scan, Store, liveness, unknown};
use crate::Lease;
mod kept;
pub(crate) mod meter;
mod recovery;
pub use kept::{Circles, KeptService};
#[cfg(all(test, target_os = "linux"))]
mod kept_tests;
use fastgate_base::RunId;
use fastgate_diag::Result;
use fastgate_schedule::model::Registration;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a process that is ending may be one that nobody can read.
const UNREAD_FOR: Duration = Duration::from_millis(500);

/// A killed run whose services stay on, because a process of it still runs or may.
#[derive(Debug, PartialEq, Eq)]
pub struct Leftover {
    pub run: RunId,
    /// Its processes, as far as they can be named, or why it cannot be told whether it has any.
    pub still: std::result::Result<Vec<u32>, String>,
}

fn holds(launch: &LaunchRecord, prefix: &str) -> bool {
    let mut keys = launch.external_services.iter();
    keys.any(|key| key.starts_with(prefix))
}

fn succeeds(actual: &Registration, prior: &Registration) -> bool {
    actual.run == prior.run && actual.ledger_root == prior.ledger_root && actual.seq > prior.seq
}

impl Lease {
    /// Claim a slot, replace an intent with a verified identity, or forget an
    /// individually retired service. The service owner interprets the opaque handles and verifies
    /// their retirement. None of these changes releases grant memory.
    pub fn change_service(
        &self,
        prefix: &str,
        limit: usize,
        old: Option<&str>,
        new: Option<&str>,
    ) -> Result<()> {
        let full = |held: &BTreeSet<String>, _: &str| {
            limit != usize::MAX && held.iter().filter(|h| h.starts_with(prefix)).count() >= limit
        };
        self.replace_service(prefix, full, old, new, None)
    }

    /// As [`Self::change_service`], where the handles of `prefix` may hold `limit` bytes together.
    /// `size` reads the bytes a handle records. A handle it cannot read leaves no room.
    pub fn change_service_bytes(
        &self,
        prefix: &str,
        limit: u64,
        size: &dyn Fn(&str) -> Option<u64>,
        old: Option<&str>,
        new: Option<&str>,
    ) -> Result<()> {
        let full = |held: &BTreeSet<String>, key: &str| {
            held.iter()
                .map(String::as_str)
                .filter(|h| h.starts_with(prefix))
                .chain([key])
                .try_fold(0u64, |sum, handle| sum.checked_add(size(handle)?))
                .is_none_or(|bytes| bytes > limit)
        };
        self.replace_service(prefix, full, old, new, None)
    }

    /// Register a copy and its service in the same write. A run can reserve a
    /// service without reaching the check that uses it.
    pub fn change_copy(
        &self,
        id: &str,
        prefix: &str,
        old: Option<&str>,
        new: Option<&str>,
    ) -> Result<()> {
        self.replace_service(prefix, |_, _| false, old, new, Some(id))
    }

    /// `full` says whether the handles held leave no room for a new one.
    fn replace_service(
        &self,
        prefix: &str,
        full: impl Fn(&BTreeSet<String>, &str) -> bool,
        old: Option<&str>,
        new: Option<&str>,
        service: Option<&str>,
    ) -> Result<()> {
        let store = self.store();
        store.update_services(&self.registration(), true, |launch| {
            if self.external_memory() == 0
                || (old.is_none() && new.is_none())
                || (prefix.is_empty() && old.is_some())
                || old
                    .into_iter()
                    .chain(new)
                    .any(|h| h.is_empty() || !h.starts_with(prefix))
                || !(launch.before_launch() || launch.external_memory.is_some())
            {
                return Err(unknown(
                    self.run(),
                    "the service has no active external reservation",
                ));
            }
            let held = &mut launch.external_services;
            if let Some(key) = old
                && !held.remove(key)
            {
                return Err(unknown(self.run(), "the service identity changed"));
            }
            if let Some(key) = new {
                if full(held, key) {
                    return Err(unknown(
                        self.run(),
                        "the memory reserved for services is full",
                    ));
                }
                if let Some(service) = service
                    && old.is_none()
                {
                    launch.used_services.insert(service.to_owned());
                }
                if !held.insert(key.into()) {
                    return Err(unknown(self.run(), "duplicate service receipt"));
                }
            }
            Ok(())
        })
    }

    /// The starter may recover external resources after its worker tree has exited,
    /// while the starter itself still holds the grant.
    pub fn services_to_retire(&self) -> Result<BTreeSet<String>> {
        let store = self.store();
        let _lock = store.admission()?;
        let launch = store.registered_launch(&self.registration())?;
        if !launch.external_services.is_empty()
            && !matches!(store.launch_presence(&launch), Presence::Absent)
        {
            return Err(unknown(
                self.run(),
                "external services retained until the worker tree exits",
            ));
        }
        Ok(launch.external_services)
    }
}

impl Store {
    /// Read registered handles without retiring any worker or contacting a service.
    pub fn registered_services(&self) -> Result<Vec<(Registration, BTreeSet<String>)>> {
        self.registered_services_locked(&self.admission()?)
    }

    fn registered_services_locked(
        &self,
        _guard: &super::Admission,
    ) -> Result<Vec<(Registration, BTreeSet<String>)>> {
        let scan = self.service_owners()?;
        if let Some(damage) = scan.damaged.iter().find(|entry| entry.lease) {
            return Err(super::io(
                self.root(),
                "read service owner",
                &std::io::Error::other(damage.why.clone()),
            ));
        }
        let mut result = Vec::new();
        for live in scan.leases {
            let owner = live.lease.ticket.registration();
            let launch = self.service_launch(&owner)?;
            if !launch.external_services.is_empty() {
                result.push((owner, launch.external_services));
            }
        }
        Ok(result)
    }

    /// Only finalize empty slices containing a handle for this collector.
    pub fn abandoned_services_matching(
        &self,
        prefix: &str,
    ) -> Result<Vec<(Registration, BTreeSet<String>)>> {
        self.abandoned_services_for(prefix, |_| true)
    }

    /// Ignore unrelated grants before inspecting or retiring any scopes.
    pub fn abandoned_services_for(
        &self,
        prefix: &str,
        relevant: impl Fn(&fastgate_schedule::model::Lease) -> bool,
    ) -> Result<Vec<(Registration, BTreeSet<String>)>> {
        let lock = self.admission()?;
        let mut abandoned = Vec::new();
        let mut retiring = Vec::new();
        let scan = self.service_owners()?;
        for (_, registration, launch) in self.unattended_services(&scan, prefix, relevant)? {
            match self.launch_presence(&launch) {
                Presence::Absent => abandoned.push((registration, launch.external_services)),
                Presence::Retiring => retiring.push((registration, launch)),
                Presence::Present | Presence::Unknown(_) => {}
            }
        }
        drop(lock);
        for (registration, launch) in retiring {
            let handles = self.retire_service_slice(&registration, &launch)?;
            if !handles.is_empty() {
                abandoned.push((registration, handles));
            }
        }
        Ok(abandoned)
    }

    /// The launches in `scan` that nobody attends any more and that hold a handle that begins with
    /// `prefix`, each with its lease's file.
    fn unattended_services(
        &self,
        scan: &Scan,
        prefix: &str,
        relevant: impl Fn(&fastgate_schedule::model::Lease) -> bool,
    ) -> Result<Vec<(PathBuf, Registration, LaunchRecord)>> {
        let mut found = Vec::new();
        for path in scan.unattended.iter().chain(&scan.retiring) {
            let Some(lease) = self.read_lease(path)? else {
                continue;
            };
            if !relevant(&lease) {
                continue;
            }
            let registration = lease.ticket.registration();
            let launch = self.service_launch(&registration)?;
            if holds(&launch, prefix) {
                found.push((path.clone(), registration, launch));
            }
        }
        Ok(found)
    }

    /// The killed runs with a handle that begins with `prefix` that keep their services on.
    pub fn leftovers(&self, prefix: &str) -> Result<Vec<Leftover>> {
        Ok(self.leftovers_locked(&self.admission()?, prefix)?.1)
    }

    /// As [`Self::leftovers`], with the lease files of those that still have a process.
    fn leftovers_locked(
        &self,
        _: &super::Admission,
        prefix: &str,
    ) -> Result<(Vec<PathBuf>, Vec<Leftover>)> {
        let scan = self.service_owners()?;
        let (mut paths, mut left) = (Vec::new(), Vec::new());
        for (path, registration, launch) in self.unattended_services(&scan, prefix, |_| true)? {
            let still = match self.launch_presence(&launch) {
                Presence::Present => Ok(self.launch_occupants(&launch)),
                Presence::Unknown(why) => Err(why),
                Presence::Absent | Presence::Retiring => continue,
            };
            paths.push(path);
            left.push(Leftover {
                run: registration.run,
                still,
            });
        }
        // A scan sets a lease aside as damaged when nothing shows whether its run has ended.
        for lease in scan.damaged.into_iter().filter(|entry| entry.lease) {
            if let Ok(run) = RunId::new(&lease.run)
                && let Ok(Some(launch)) = self.launch_record(&run)
                && holds(&launch, prefix)
            {
                let still = Err(lease.why);
                left.push(Leftover { run, still });
            }
        }
        Ok((paths, left))
    }

    /// Ends what killed runs with a handle that begins with `prefix` left running, by the same
    /// proof and stop as a run that waits for their room, and gives it `within` to go. Returns
    /// those that then keep their services on.
    pub fn end_leftovers(&self, prefix: &str, within: Duration) -> Result<Vec<Leftover>> {
        let until = Instant::now() + within;
        let mut told = Instant::now();
        loop {
            let lock = self.admission()?;
            let (paths, left) = self.leftovers_locked(&lock, prefix)?;
            // A claim that cannot be written leaves the run as it is, and it is returned.
            let _ = self.claim_orphans(&lock, &paths);
            drop(lock);
            if left.iter().any(|run| run.still.is_ok()) {
                told = Instant::now();
            }
            if left.is_empty() || Instant::now() >= until.min(told + UNREAD_FOR) {
                return Ok(left);
            }
            fastgate_base::bounded_io::within(Some(until), || self.sweep_orphans());
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// The abandoned services without a handle that begins with `prefix`, each with who asked for
    /// it. This ends none of them, because only the home that made a handle can check it.
    pub fn abandoned_elsewhere(
        &self,
        prefix: &str,
    ) -> Result<Vec<(fastgate_schedule::model::Who, BTreeSet<String>)>> {
        let _lock = self.admission()?;
        let scan = self.service_owners()?;
        let mut found = Vec::new();
        for path in scan.unattended.iter().chain(&scan.retiring) {
            let Some(lease) = self.read_lease(path)? else {
                continue;
            };
            let launch = self.service_launch(&lease.ticket.registration())?;
            let handles = launch.external_services;
            if !handles.iter().any(|key| key.starts_with(prefix)) {
                found.push((lease.ticket.who, handles));
            }
        }
        Ok(found)
    }

    /// Reclaim the abandoned owner's existing lease lock for the complete
    /// ordered batch. A concurrent collector or a live starter wins outright.
    pub fn claim_service_recovery(
        &self,
        owner: &Registration,
    ) -> Result<Option<(fastgate_base::fs::record_lock::RecordLock, BTreeSet<String>)>> {
        self.claim_service_recovery_locked(&self.admission()?, owner)
    }

    fn claim_service_recovery_locked(
        &self,
        _guard: &super::Admission,
        owner: &Registration,
    ) -> Result<Option<(fastgate_base::fs::record_lock::RecordLock, BTreeSet<String>)>> {
        use fastgate_base::fs::{file, record_lock::RecordLock, regular};
        let path = self.lease_path(&owner.run);
        let Some(handle) =
            regular::open(&path).map_err(|_| unknown(&owner.run, "cannot open cleanup lease"))?
        else {
            return Ok(None);
        };
        let held = match RecordLock::try_exclusive(handle, &path) {
            Ok(held) => held,
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(_) => return Err(unknown(&owner.run, "cannot claim cleanup lease")),
        };
        if !file::id_from_file(held.file())
            .and_then(|id| file::id_at(&path).map(|f| f == id))
            .unwrap_or(false)
        {
            return Err(unknown(&owner.run, "cleanup lease changed"));
        }
        let Some(current) = self.read_lease(&path)? else {
            return Ok(None);
        };
        let actual = current.ticket.registration();
        if actual != *owner {
            if succeeds(&actual, owner) {
                // A new service occupied the name between the candidate
                // scan and this claim. Its receipt belongs to a later scan.
                return Ok(None);
            }
            return Err(unknown(&owner.run, "cleanup lease changed"));
        }
        let launch = self.service_launch(owner)?;
        if self.launch_presence(&launch) != Presence::Absent {
            return Ok(None);
        }
        Ok(Some((held, launch.external_services)))
    }

    /// Recheck the current receipts under the already-held recovery lease.
    pub fn recovering_services(&self, owner: &Registration) -> Result<BTreeSet<String>> {
        let _lock = self.admission()?;
        let current = self.service_launch(owner)?;
        if self.launch_presence(&current) != Presence::Absent {
            return Err(unknown(&owner.run, "service worker still present"));
        }
        Ok(current.external_services)
    }

    /// The starter died before removing its empty slice. Stop only its verified
    /// activation outside admission, then prove the same grant is still abandoned.
    fn retire_service_slice(
        &self,
        owner: &Registration,
        launch: &LaunchRecord,
    ) -> Result<BTreeSet<String>> {
        if !launch.stop_verified_slice() {
            return Err(unknown(
                &owner.run,
                "could not retire the service worker's empty slice",
            ));
        }
        self.after_service_slice(owner)
    }

    fn after_service_slice(&self, owner: &Registration) -> Result<BTreeSet<String>> {
        let _lock = self.admission()?;
        let path = self.lease_path(&owner.run);
        let current = match self.registered_launch(owner) {
            Ok(current) => current,
            Err(why) => {
                // A competing collector can finish and admission can
                // archive or supersede the lease before this recheck.
                self.check_pinned()?;
                return match self.read_lease(&path)? {
                    None if self.archived_registration(owner)? => Ok(BTreeSet::new()),
                    Some(lease) if succeeds(&lease.ticket.registration(), owner) => {
                        Ok(BTreeSet::new())
                    }
                    _ => Err(why),
                };
            }
        };
        match (self.launch_presence(&current), liveness(&path)) {
            (Presence::Absent, Liveness::Dead) => Ok(current.external_services),
            // Another collector acquired this exact registration after
            // the verified slice retired. Leave its batch to it and rescan.
            (Presence::Absent, Liveness::Alive) => Ok(BTreeSet::new()),
            _ => Err(unknown(
                &owner.run,
                "service worker retirement is unverified",
            )),
        }
    }

    /// Whether `registration` is among the leases set aside.
    fn archived_registration(&self, registration: &Registration) -> Result<bool> {
        let archived = self
            .dir("retired")
            .join(format!("{}.json", registration.run));
        Ok(self
            .read_lease(&archived)?
            .is_some_and(|lease| lease.ticket.registration() == *registration))
    }

    /// A remote engine may outlive the local boot. Read the original registration
    /// without authorizing use of its stale process or systemd identities.
    pub(in crate::store) fn service_launch(
        &self,
        registration: &Registration,
    ) -> Result<LaunchRecord> {
        self.launch_record(&registration.run)?
            .filter(|launch| {
                launch.registered == Some(registration.seq) || launch.external_services.is_empty()
            })
            .ok_or_else(|| unknown(&registration.run, "the service registration changed"))
    }

    /// Record the exact identity found for an interrupted create before any
    /// removal. A second cleanup cannot replace a handle already consumed.
    pub fn identify_service(
        &self,
        registration: &Registration,
        old: &str,
        new: &str,
    ) -> Result<()> {
        self.update_services(registration, false, |launch| {
            if new.is_empty()
                || !launch.external_services.remove(old)
                || !launch.external_services.insert(new.into())
            {
                return Err(unknown(
                    &registration.run,
                    "service registration changed during recovery",
                ));
            }
            Ok(())
        })
    }

    /// Release only the handles this caller has proved gone, never a successor's.
    pub fn services_retired(
        &self,
        registration: &Registration,
        handles: &BTreeSet<String>,
    ) -> Result<()> {
        self.update_services(registration, false, |launch| {
            launch
                .external_services
                .retain(|key| !handles.contains(key));
            Ok(())
        })
    }

    /// Stage and flush without holding admission. A sibling may register a
    /// different service meanwhile. Reapply the change to its newer record.
    fn update_services(
        &self,
        owner: &Registration,
        live: bool,
        change: impl Fn(&mut LaunchRecord) -> Result<()>,
    ) -> Result<()> {
        let deadline = super::staged::deadline();
        let lease = self.lease_path(&owner.run);
        let file = fastgate_base::fs::regular::open(&lease)
            .ok()
            .flatten()
            .ok_or_else(|| unknown(&owner.run, "missing service lease"))?;
        let cutoff = fastgate_base::bounded_io::cutoff_for(deadline)
            .map_err(|e| super::io(&lease, "flushed", &e))?;
        #[cfg(test)]
        let stall = crate::stalls::take(crate::stalls::Point::LeaseFlush);
        fastgate_base::bounded_io::write_before(cutoff, move || {
            #[cfg(test)]
            crate::stalls::hold(stall);
            file.sync_all()
        })
        .map_err(|e| super::io(&lease, "flushed", &e))?;
        loop {
            let before = self.service_launch(owner)?;
            let mut after = before.clone();
            change(&mut after)?;
            let ticket = self
                .read_lease(&lease)?
                .filter(|l| l.ticket.registration() == *owner)
                .ok_or_else(|| unknown(&owner.run, "the service lease changed"))?
                .ticket;
            if !before.on_this_boot()? {
                let mut current = LaunchRecord::for_ticket(&ticket);
                current.external_services = after.external_services;
                current.external_memory = after.external_memory;
                current.containers = after.containers;
                current.service_fixed = after.service_fixed;
                current.stage = super::Stage::Ended;
                after = current;
            }
            if !live && after.external_memory.is_some() {
                after
                    .advance(super::LaunchMove::End)
                    .map_err(super::illegal)?;
            }
            // After borrower retirement only one cleanup command runs at
            // a time. The scan accounts for the surviving services separately.
            if !live
                && !after.external_services.is_empty()
                && ticket.allocation_parent().is_none()
                && !ticket.ask.claims_only()
                && ticket.ask.slots.is_empty()
            {
                after.remaining_threads = Some(1);
            }
            let prepared = self.stage_launch(&owner.run, &after, deadline)?;
            let lock = self.admission_for_start(Some(deadline))?;
            let current = self.service_launch(owner)?;
            if current != before {
                continue;
            }
            if live && (!current.on_this_boot()? || liveness(&lease) != Liveness::Alive)
                || !live && self.launch_presence(&current) != Presence::Absent
                || self
                    .read_lease(&lease)?
                    .is_none_or(|l| l.ticket.registration() != *owner)
            {
                return Err(unknown(&owner.run, "service owner or borrowers changed"));
            }
            prepared.check_parent(self.pinned("leases"))?;
            let installed = prepared.install()?;
            drop(lock);
            return installed.sync();
        }
    }
}
