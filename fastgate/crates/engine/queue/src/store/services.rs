//! Resources outside the cgroup have an independent lifetime. Record exact identities
//! before starting them. A dead process tree alone cannot give their memory back.
use super::{LaunchRecord, Liveness, Presence, Store, liveness, unknown};
use crate::Lease;
use fastgate_diag::Result;
use fastgate_schedule::model::Registration;
use std::collections::BTreeSet;

impl Lease {
    /// Add a handle only under this grant's locked registration. The service owner
    /// interprets the opaque handle and verifies its retirement.
    pub fn register_service(&self, handle: String) -> Result<()> {
        let store = self.store();
        let lock = store.admission()?;
        let mut launch = store.registered_launch(&self.registration())?;
        if self.external_memory() == 0
            || handle.is_empty()
            || liveness(&store.lease_path(self.run())) != Liveness::Alive
            || !(launch.before_launch() || launch.external_memory.is_some())
        {
            return Err(unknown(
                self.run(),
                "the service has no active external reservation",
            ));
        }
        launch.external_services.insert(handle);
        store.write_launch(&lock, self.run(), &launch)
    }

    /// The starter may recover external resources after its worker tree has exited,
    /// while the starter itself still holds the grant.
    pub fn services_to_retire(&self) -> Result<BTreeSet<String>> {
        let store = self.store();
        let _lock = store.admission()?;
        let launch = store.registered_launch(&self.registration())?;
        if !launch.external_services.is_empty()
            && store.launch_presence(&launch) != Presence::Absent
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
    /// Recoverable services after both the starter lock and the worker tree are gone.
    pub fn abandoned_services(&self) -> Result<Vec<(Registration, BTreeSet<String>)>> {
        let lock = self.admission()?;
        let scan = self.scan()?;
        let mut abandoned = Vec::new();
        let mut retiring = Vec::new();
        for path in scan.unattended.into_iter().chain(scan.retiring) {
            let Some(lease) = self.read_lease(&path)? else {
                continue;
            };
            let registration = lease.ticket.registration();
            let launch = self.service_launch(&registration)?;
            if launch.external_services.is_empty() {
                continue;
            }
            match self.launch_presence(&launch) {
                Presence::Absent => abandoned.push((registration, launch.external_services)),
                Presence::Retiring => retiring.push((registration, launch)),
                Presence::Present | Presence::Unknown(_) => {}
            }
        }
        drop(lock);
        for (registration, launch) in retiring {
            let handles = self.retire_service_slice(&registration, &launch)?;
            abandoned.push((registration, handles));
        }
        Ok(abandoned)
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
        let _lock = self.admission()?;
        let current = self.registered_launch(owner)?;
        if liveness(&self.lease_path(&owner.run)) != Liveness::Dead
            || self.launch_presence(&current) != Presence::Absent
        {
            return Err(unknown(
                &owner.run,
                "service worker retirement is unverified",
            ));
        }
        Ok(current.external_services)
    }

    /// A remote engine may outlive the local boot. Read the original registration
    /// without authorizing use of its stale process or systemd identities.
    fn service_launch(&self, registration: &Registration) -> Result<LaunchRecord> {
        self.launch_record(&registration.run)?
            .filter(|launch| {
                launch.registered == Some(registration.seq) || launch.external_services.is_empty()
            })
            .ok_or_else(|| unknown(&registration.run, "the service registration changed"))
    }

    /// Release only the handles this caller has proved gone, never a successor's.
    pub fn services_retired(
        &self,
        registration: &Registration,
        handles: &BTreeSet<String>,
    ) -> Result<()> {
        let lock = self.admission()?;
        let ticket = self
            .read_lease(&self.lease_path(&registration.run))?
            .map(|lease| lease.ticket)
            .filter(|ticket| ticket.registration() == *registration)
            .ok_or_else(|| unknown(&registration.run, "the service lease changed"))?;
        let mut launch = self.service_launch(registration)?;
        if self.launch_presence(&launch) != Presence::Absent {
            return Err(unknown(
                &registration.run,
                "service borrowers have not exited",
            ));
        }
        launch
            .external_services
            .retain(|key| !handles.contains(key));
        if !launch.on_this_boot()? {
            let mut current = LaunchRecord::for_ticket(&ticket);
            current.external_services = launch.external_services;
            current.stage = super::Stage::Ended;
            launch = current;
        }
        self.write_launch(&lock, &registration.run, &launch)
    }
}
