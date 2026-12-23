//! Keep the machine charge whole and let the runner use only the part inside its slice.

use super::Lease;
use crate::store::LaunchRecord;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_exec::isolation::host::COPIES_SHARE_GRANT;
use fastgate_schedule::model;
use std::num::NonZeroU64;
use std::sync::atomic::Ordering;

impl Lease {
    /// The hard ceiling for the runner and all its children, in bytes.
    pub fn runner_memory(&self) -> u64 {
        self.runner_memory.load(Ordering::Acquire)
    }

    /// The most memory the run had: what this process knows, or what the run grew to meanwhile.
    pub fn most_memory(&self) -> u64 {
        let record = self.store.registered_launch(&self.registration());
        let grown = record.ok().and_then(|record| record.expanded_memory);
        self.runner_memory().max(grown.unwrap_or(0))
    }

    /// Bytes of the original grant that the launcher kept outside the runner's slice.
    pub fn external_memory(&self) -> u64 {
        self.memory().saturating_sub(self.runner_memory())
    }

    pub(crate) fn require_reservation(&self) -> Result<()> {
        minimum(self.record(), self.external_memory())
    }

    /// Reserve part of this root grant once, before launch, for independently capped services.
    /// Every process in the runner's slice shares the lower hard limit. The caller enforces
    /// the services' own limits and closes them before releasing this lease.
    pub fn reserve_external_memory(&mut self, bytes: u64) -> Result<()> {
        let Some(bytes) = NonZeroU64::new(bytes) else {
            return Ok(());
        };
        if !self.has_owned_scope() {
            return Err(refused("external memory requires an owned root run slice"));
        }
        if self.external_memory() != 0 || !self.before_launch()? {
            return Err(refused(
                "external memory can be reserved only once before launch",
            ));
        }
        self.runner_memory = split(self.record(), bytes)?.into();
        Ok(())
    }

    /// Reserve the memory of the copies this run starts beside its tests. macOS gives a run no
    /// slice to split, so there the queue holds the same full charge, every other refusal stays,
    /// and the copies share the run's memory with its tests.
    pub fn reserve_copies(&mut self, bytes: u64) -> Result<()> {
        if COPIES_SHARE_GRANT
            && let Some(bytes) = NonZeroU64::new(bytes)
            && !self.is_inherited()
        {
            if !self.before_launch()? {
                return Err(refused("copies can be reserved only before launch"));
            }
            return split(self.record(), bytes).map(drop);
        }
        self.reserve_external_memory(bytes)
    }

    fn before_launch(&self) -> Result<bool> {
        let launch = self.store.registered_launch(&self.registration())?;
        Ok(launch.before_launch())
    }
}

impl LaunchRecord {
    /// Recover the slice budget from the registration that actually launched the worker.
    pub(crate) fn runner_memory(&self, lease: &model::Lease) -> Result<u64> {
        let Some(bytes) = self.external_memory else {
            minimum(lease, 0)?;
            return self.held_memory(lease);
        };
        if self.registered != Some(lease.ticket.seq) || self.slice_dir.is_none() {
            return Err(refused("external memory has no matching launch slice"));
        }
        split(lease, bytes)
    }

    /// The grant, or what the run has once it grew.
    fn held_memory(&self, lease: &model::Lease) -> Result<u64> {
        self.expanded_memory
            .map_or(Ok(lease.grant.memory), |memory| self.grown(lease, memory))
    }

    /// What the queue counts for the run: what it has, or what it was promised when that is more. The
    /// run may use only [`Self::runner_memory`].
    pub(crate) fn charged_memory(&self, lease: &model::Lease) -> Result<u64> {
        let held = self.runner_memory(lease)?;
        self.promised_memory
            .map_or(Ok(held), |memory| Ok(self.grown(lease, memory)?.max(held)))
    }

    /// How high the kernel's limit of the run may rightly be, for everyone who reads that limit. It goes
    /// up before the queue is told, for what the run borrows too, and never comes down again, so what
    /// the run has or is charged for says nothing about it. Its lease says how far it goes.
    pub(crate) fn most_allowed(&self, lease: &model::Lease) -> Result<u64> {
        let charged = self.charged_memory(lease)?;
        let grow = lease.ticket.ask.grow.filter(|_| self.raises());
        Ok(charged.max(grow.and_then(|growth| growth.live).unwrap_or(0)))
    }

    /// Shows that the kernel holds the run's slice to no more than [`Self::most_allowed`], without swap.
    pub(crate) fn verify_limit(&self, lease: &model::Lease) -> std::result::Result<(), String> {
        let dir = self.slice_dir.as_deref().ok_or("the run has no slice")?;
        let most = self.most_allowed(lease).map_err(|d| d.cause)?;
        crate::scope::verify_memory_cap(dir, most).map(drop)
    }

    /// `memory`, when the run may have grown to it: never less than its grant, and never more than
    /// its lease says.
    fn grown(&self, lease: &model::Lease, memory: u64) -> Result<u64> {
        let most = lease.ticket.ask.grow.and_then(|growth| growth.live);
        if self.registered != Some(lease.ticket.seq)
            || memory < lease.grant.memory
            || most.is_none_or(|most| memory > most)
        {
            return Err(crate::store::unknown(
                lease.run(),
                "invalid expanded memory",
            ));
        }
        Ok(memory)
    }
}

fn minimum(lease: &model::Lease, bytes: u64) -> Result<()> {
    if bytes < lease.ticket.ask.external_minimum() {
        return Err(refused("missing shared service reservation"));
    }
    Ok(())
}

fn split(lease: &model::Lease, bytes: NonZeroU64) -> Result<u64> {
    minimum(lease, bytes.get())?;
    if lease.ticket.allocation_parent().is_some() || lease.ticket.explicit_share() {
        return Err(refused("external memory requires an owned root run slice"));
    }
    lease
        .grant
        .memory
        .checked_sub(bytes.get())
        .filter(|left| *left >= crate::machine::runner_minimum_bytes())
        .ok_or_else(|| refused("external memory must leave at least one page for the runner"))
}

fn refused(why: &str) -> Box<Diagnostic> {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).boxed()
}

#[test]
fn external_split_requires_one_full_page_for_the_runner() {
    let page = crate::machine::runner_minimum_bytes();
    let ticket = model::Ticket::fixture("external", 1, 2 * page);
    let lease = model::Lease::fixture(ticket, 1);
    assert!(split(&lease, NonZeroU64::new(page + 1).unwrap()).is_err());
    assert_eq!(split(&lease, NonZeroU64::new(page).unwrap()).unwrap(), page);
}

#[test]
fn warm_allowances_are_carved_out_of_every_borrower() {
    let page = crate::machine::runner_minimum_bytes();
    let mut ticket = model::Ticket::fixture("external", 1, 4 * page);
    ticket.ask.shared_memory.insert("mail".into(), 2 * page);
    ticket.ask.shared_memory.insert("store".into(), page);
    let lease = model::Lease::fixture(ticket, 1);
    let start = LaunchRecord::for_ticket(&lease.ticket);
    assert!(start.runner_memory(&lease).is_err());
    assert!(split(&lease, NonZeroU64::new(2 * page).unwrap()).is_err());
    assert_eq!(
        split(&lease, NonZeroU64::new(3 * page).unwrap()).unwrap(),
        page
    );
}
