//! Keep the machine charge whole and let the runner use only the part inside its slice.

use super::Lease;
use crate::store::LaunchRecord;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model;
use std::num::NonZeroU64;

impl Lease {
    /// The hard ceiling for the runner and all its children, in bytes.
    pub fn runner_memory(&self) -> u64 {
        self.runner_memory
    }

    /// Bytes of the original grant that the launcher kept outside the runner's slice.
    pub fn external_memory(&self) -> u64 {
        self.memory() - self.runner_memory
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
        if self.external_memory() != 0
            || !self
                .store
                .registered_launch(&self.registration())?
                .before_launch()
        {
            return Err(refused(
                "external memory can be reserved only once before launch",
            ));
        }
        self.runner_memory = split(self.record(), bytes)?;
        Ok(())
    }
}

impl LaunchRecord {
    /// Recover the slice budget from the registration that actually launched the worker.
    pub(crate) fn runner_memory(&self, lease: &model::Lease) -> Result<u64> {
        let Some(bytes) = self.external_memory else {
            return Ok(lease.grant.memory);
        };
        if self.registered != Some(lease.ticket.seq) || self.slice_dir.is_none() {
            return Err(refused("external memory has no matching launch slice"));
        }
        split(lease, bytes)
    }
}

fn split(lease: &model::Lease, bytes: NonZeroU64) -> Result<u64> {
    if lease.ticket.allocation_parent().is_some() || lease.ticket.explicit_share() {
        return Err(refused("external memory requires an owned root run slice"));
    }
    #[cfg(target_os = "linux")]
    let page = rustix::param::page_size() as u64;
    #[cfg(not(target_os = "linux"))]
    let page = 1;
    lease
        .grant
        .memory
        .checked_sub(bytes.get())
        .filter(|left| *left >= page)
        .ok_or_else(|| refused("external memory must leave at least one page for the runner"))
}

fn refused(why: &str) -> Box<Diagnostic> {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).boxed()
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn external_split_requires_one_full_page_for_the_runner() {
    let page = rustix::param::page_size() as u64;
    let ticket = model::Ticket::fixture("external", 1, 2 * page);
    let lease = model::Lease::fixture(ticket, 1);
    assert!(split(&lease, NonZeroU64::new(page + 1).unwrap()).is_err());
    assert_eq!(split(&lease, NonZeroU64::new(page).unwrap()).unwrap(), page);
}
