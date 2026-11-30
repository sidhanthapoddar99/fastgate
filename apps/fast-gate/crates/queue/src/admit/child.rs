//! A child allocation can only borrow from a live, kernel-verified enclosing launch.

mod claims;
pub(super) mod memory;

use super::{Queue, Request};
use crate::model::{Grant, Registration, Ticket};
use crate::store::{Liveness, Stage, Store};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub(super) struct Parent {
    pub(super) registration: Registration,
    grant: Grant,
    pub(super) dir: PathBuf,
}

impl Parent {
    pub(super) fn place(&self, slice: Option<&crate::scope::Slice>) -> Result<()> {
        placement(&self.registration, &self.dir, slice)
    }
}

impl Queue {
    /// A worker consumes its authenticated lease. A new invocation inside a scoped job
    /// coordinates child allocations. Explicit queue-exec inheritance keeps its old rules.
    pub fn enclosing_for_run(&mut self, worker: bool) -> Result<Option<crate::Lease>> {
        self.application = true;
        self.route_nested(worker)
    }

    fn route_nested(&mut self, worker: bool) -> Result<Option<crate::Lease>> {
        let enclosing = self.enclosing()?;
        if let Some(lease) = &enclosing {
            if worker {
                lease.verify_worker()?;
                return Ok(enclosing);
            }
            let ticket = &lease.record().ticket;
            if !ticket.application_grant()
                && self.store.granted_job(&ticket.registration())?.is_none()
            {
                return Ok(enclosing);
            }
        }
        self.attach_child_budget()?;
        if worker {
            let lease = self.enclosing()?;
            if let Some(lease) = &lease {
                lease.verify_worker()?;
            }
            return Ok(lease);
        }
        if let Some(lease) = &enclosing
            && self.parent.is_none()
        {
            let parent = lease.record().ticket.registration();
            return Err(refused(
                &parent,
                "an application grant needs a verified enclosing cgroup",
            ));
        }
        Ok(None)
    }

    fn attach_child_budget(&mut self) -> Result<()> {
        self.attach_child_budget_at(&crate::machine::cgroup::own()?)
    }

    fn attach_child_budget_at(&mut self, own: &Path) -> Result<()> {
        let Some(candidate) = own
            .ancestors()
            .find(|dir| crate::scope::Slice::from_dir(dir).is_some())
        else {
            return Ok(());
        };
        let mut parent = discover(&self.store, own)?;
        if parent.is_none()
            && let Some(account) = self.store.account_for_child()?
            && let Some(found) = discover(&account, own)?
        {
            self.store = account;
            parent = Some(found);
        }
        self.parent = Some(parent.ok_or_else(|| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!(
                    "the enclosing fast-gate scope {} has no verified grant",
                    candidate.display()
                ),
            )
        })?);
        Ok(())
    }

    /// The cold-estimate ceiling for independently scheduled child jobs.
    pub fn child_memory_budget(&self) -> Option<u64> {
        self.parent.as_ref().map(|parent| parent.grant.memory)
    }

    /// Size an unmeasured workload inside its enclosing grant while leaving room for peers.
    pub fn cold_memory_for_run(&self, preferred: u64) -> Result<u64> {
        let Some(parent) = &self.parent else {
            return Ok(preferred);
        };
        let room = self.store.current_child_room(&parent.registration)?;
        if room == 0 {
            return Err(refused(
                &parent.registration,
                "its own memory use leaves no room for a child allocation",
            ));
        }
        Ok(preferred.min((parent.grant.memory / 4).max(1)).min(room))
    }

    pub(super) fn check_child_request(&self, request: &Request) -> Result<()> {
        let Some(parent) = &self.parent else {
            return Ok(());
        };
        let lease = verify(&self.store, &parent.registration, &parent.dir)?;
        let why = if request.ask.threads_min > lease.grant.threads {
            format!(
                "it needs {} threads but the enclosing grant holds {}",
                request.ask.threads_min, lease.grant.threads
            )
        } else if request.ask.memory > lease.grant.memory {
            format!(
                "it needs {} but the enclosing grant holds {}",
                crate::bytes(request.ask.memory),
                crate::bytes(lease.grant.memory)
            )
        } else if request.ask.alone && !lease.ticket.ask.alone {
            "it asks to run alone and its enclosing grant does not hold exclusivity".into()
        } else if let Some(reason) = claims::conflict(&self.store, &request.ask, lease)? {
            reason
        } else {
            let room = self.store.current_child_room(&parent.registration)?;
            return memory::check_request(
                &parent.registration,
                &request.run,
                request.ask.memory,
                room,
            );
        };
        Err(Diagnostic::error(
            &code::NEVER_FITS,
            format!(
                "run {} under {} can never start: {why}",
                request.run, parent.registration.run
            ),
        )
        .into())
    }

    pub(super) fn verify_child_ticket(&self, ticket: &Ticket) -> Result<()> {
        if let Some(registration) = ticket.allocation_parent() {
            let dir = self
                .parent
                .as_ref()
                .filter(|parent| parent.registration == *registration)
                .ok_or_else(|| refused(registration, "the child lost its enclosing grant"))?;
            verify(&self.store, registration, &dir.dir)?;
        }
        Ok(())
    }
}

fn discover(store: &Store, own: &Path) -> Result<Option<Parent>> {
    let scan = store.scan()?;
    let Some(live) = scan
        .leases
        .iter()
        .filter(|live| live.slice.as_ref().is_some_and(|dir| own.starts_with(dir)))
        .max_by_key(|live| live.slice.as_ref().map(|dir| dir.components().count()))
    else {
        return Ok(None);
    };
    let dir = live.slice.as_ref().expect("a matched slice");
    let registration = live.lease.ticket.registration();
    let lease = verify(store, &registration, dir)?;
    Ok(Some(Parent {
        registration,
        grant: lease.grant,
        dir: dir.clone(),
    }))
}

fn verify(store: &Store, registration: &Registration, dir: &Path) -> Result<crate::model::Lease> {
    let launch = store.registered_launch(registration)?;
    if launch.stage != Stage::Running
        || launch.slice_dir.as_deref() != Some(dir)
        || launch.registered != Some(registration.seq)
        || launch.ack.is_none()
        || store.cancelled(registration)?
        || store.lease_liveness(&store.lease_path(&registration.run)) != Liveness::Alive
    {
        return Err(refused(
            registration,
            "the enclosing launch is no longer running",
        ));
    }
    let pin = launch
        .slice_ownership
        .pin(dir)
        .map_err(|why| refused(registration, &why))?;
    let supervisor = launch
        .supervisor
        .ok_or_else(|| refused(registration, "the enclosing supervisor is missing"))?;
    let pin = crate::machine::cgroup::prove_membership(pin, supervisor)
        .map_err(|why| refused(registration, &why))?;
    let lease = store
        .read_lease(&store.lease_path(&registration.run))?
        .filter(|lease| lease.ticket.registration() == *registration)
        .ok_or_else(|| {
            refused(
                registration,
                "the lease disappeared while proving membership",
            )
        })?;
    if !crate::machine::cgroup::pinned_memory(pin)
        .map_err(|error| refused(registration, &error.to_string()))?
        .is_some_and(|memory| memory.max <= lease.grant.memory)
    {
        return Err(refused(
            registration,
            "the kernel does not enforce the enclosing memory grant",
        ));
    }
    Ok(lease)
}

fn placement(parent: &Registration, dir: &Path, slice: Option<&crate::scope::Slice>) -> Result<()> {
    let destination = slice
        .map(crate::scope::Slice::dir)
        .filter(|path| path.starts_with(dir) && path != dir)
        .ok_or_else(|| {
            refused(
                parent,
                "a child allocation needs a guarded scope beneath its grant",
            )
        })?;
    let own = crate::machine::cgroup::own()?;
    if let Some(lost) = crate::machine::cgroup::limit_outside(&own, &destination)? {
        return Err(refused(
            parent,
            &format!("the child scope would escape a limit at {}", lost.display()),
        ));
    }
    Ok(())
}

impl Store {
    pub(crate) fn verify_child_launch(
        &self,
        ticket: &Ticket,
        slice: Option<&crate::scope::Slice>,
    ) -> Result<()> {
        let Some(parent) = ticket.allocation_parent() else {
            return Ok(());
        };
        let dir = self
            .registered_launch(parent)?
            .slice_dir
            .ok_or_else(|| refused(parent, "the enclosing slice is missing"))?;
        placement(parent, &dir, slice)?;
        verify(self, parent, &dir)?;
        Ok(())
    }

    pub(crate) fn verify_child_authorization(&self, ticket: &Ticket) -> Result<()> {
        if let Some(parent) = ticket.allocation_parent() {
            let dir = self
                .registered_launch(parent)?
                .slice_dir
                .ok_or_else(|| refused(parent, "the enclosing slice is missing"))?;
            verify(self, parent, &dir)?;
        }
        Ok(())
    }
}

fn refused(registration: &Registration, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("cannot borrow from run {}: {why}", registration.run),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_fast_gate_ancestor_without_a_verified_grant_is_an_error() {
        let path = tempfile::tempdir().unwrap();
        let store = Store::at(path.path()).unwrap();
        let limits = crate::Limits::from_config(&Default::default()).unwrap();
        let mut queue = Queue::new(store, limits);
        let own = Path::new(
            "/sys/fs/cgroup/app-fastgate_missing_300_123456789abcd_0.slice/producer.scope",
        );
        let why = queue.attach_child_budget_at(own).unwrap_err();
        assert_eq!(why.code.id, code::COMMAND_NOT_RUN.id);
        assert!(why.cause.contains("fastgate_missing") && why.cause.contains("no verified grant"));
    }
}
