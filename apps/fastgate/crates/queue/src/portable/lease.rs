use crate::{RunId, Store, model};
use fastgate_store::flock::FileLock;
use std::time::Duration;

pub use crate::lease_env::*;

#[derive(Debug)]
pub struct Lease {
    store: Store,
    record: model::Lease,
    owner: Option<FileLock>,
    waited: Duration,
}

impl Lease {
    pub(crate) fn owned(
        store: Store,
        record: model::Lease,
        owner: FileLock,
        waited: Duration,
    ) -> Self {
        Self {
            store,
            record,
            owner: Some(owner),
            waited,
        }
    }

    pub(crate) fn borrowed(store: Store, record: model::Lease) -> Self {
        Self {
            store,
            record,
            owner: None,
            waited: Duration::ZERO,
        }
    }

    pub(crate) fn owns(&self) -> bool {
        self.owner.is_some()
    }

    pub fn run(&self) -> &RunId {
        self.record.run()
    }
    pub fn store(&self) -> &Store {
        &self.store
    }
    pub fn threads(&self) -> u32 {
        self.record.grant.threads
    }
    pub fn memory(&self) -> u64 {
        self.record.grant.memory
    }
    pub fn waited(&self) -> Duration {
        self.waited
    }
    pub fn record(&self) -> &model::Lease {
        &self.record
    }
    pub fn registration(&self) -> model::Registration {
        self.record.ticket.registration()
    }

    pub fn release(mut self) -> std::io::Result<()> {
        if let Some(owner) = self.owner.take() {
            owner.unlock()?;
        }
        Ok(())
    }

    pub fn env(&self) -> Vec<(String, String)> {
        let width = self.threads().to_string();
        let slots = self
            .record
            .ticket
            .ask
            .slots
            .iter()
            .map(|(name, slot)| format!("{name}={}", slot.taken(self.threads())))
            .collect::<Vec<_>>()
            .join(",");
        LEASE_ENV_NAMES
            .into_iter()
            .filter_map(|name| {
                let value = match name {
                    LEASE_ENV => self.run().to_string(),
                    MEMORY_ENV => self.memory().to_string(),
                    SLOTS_ENV if slots.is_empty() => return None,
                    SLOTS_ENV => slots.clone(),
                    _ => width.clone(),
                };
                Some((name.to_owned(), value))
            })
            .collect()
    }
}
