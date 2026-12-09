use crate::Store;
use fastgate_base::RunId;
use fastgate_base::fs::flock::FileLock;
use fastgate_schedule::model;
use std::time::Duration;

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
        let threads = self.threads();
        let slots = self
            .record
            .ticket
            .ask
            .slots
            .iter()
            .map(|(name, slot)| (name.as_str(), slot.taken(threads)));
        crate::lease_env::bindings(self.run(), threads, self.memory(), slots)
    }
}
