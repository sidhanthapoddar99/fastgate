//! Hold the same lane's controller flock and journal mutation guard through provider operations.

use crate::lanes::journal::{LaneJournal, Owner, try_lock};
use crate::lanes::{Generation, RootIdentity};
use rustix::io::Errno;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

pub(super) type Controller = Arc<Mutex<LaneJournal>>;

pub(super) struct Claims<'a> {
    controller: Option<&'a Controller>,
    locked: Option<(MutexGuard<'a, LaneJournal>, Owner)>,
}

impl<'a> Claims<'a> {
    pub fn lock(controller: Option<&'a Controller>, generation: &Generation) -> io::Result<Self> {
        let Some(controller) = controller else {
            #[cfg(test)]
            return Ok(Self {
                controller: None,
                locked: None,
            });
            #[cfg(not(test))]
            return Err(Errno::STALE.into());
        };
        let journal = try_lock(controller)?;
        let owner = journal
            .active()
            .filter(|owner| generation.matches_journal(owner))
            .cloned()
            .ok_or(Errno::STALE)?;
        Ok(Self {
            controller: Some(controller),
            locked: Some((journal, owner)),
        })
    }

    pub fn retain_controller(&self) -> Option<Controller> {
        self.controller.cloned()
    }

    pub fn publish(&mut self, key: &str, provider: RootIdentity) -> io::Result<()> {
        #[cfg(test)]
        BEFORE_PUBLISH.take().map_or(Ok(()), |cut| cut())?;
        self.change(|journal, owner| journal.publish(owner, key, provider))
    }

    pub fn change(
        &mut self,
        change: impl FnOnce(&mut LaneJournal, &Owner) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some((journal, owner)) = &mut self.locked {
            change(journal, owner)?;
        }
        Ok(())
    }
}

pub(super) fn same_controller(left: Option<&Controller>, right: Option<&Controller>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        (None, None) => cfg!(test),
        _ => false,
    }
}

#[cfg(test)]
type Cut = Box<dyn FnOnce() -> io::Result<()>>;

#[cfg(test)]
thread_local! {
    static BEFORE_PUBLISH: std::cell::RefCell<Option<Cut>> = std::cell::RefCell::new(None);
}

#[cfg(test)]
pub(super) fn before_publish(cut: impl FnOnce() -> io::Result<()> + 'static) {
    assert!(BEFORE_PUBLISH.replace(Some(Box::new(cut))).is_none());
}
