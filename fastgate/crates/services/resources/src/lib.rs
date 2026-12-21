//! One private container per executing borrower. The queue keeps each intent
//! until the service and its private storage are both proved gone.

pub mod cleanup;
pub mod container;
pub mod docker;
mod receipt;
pub use receipt::{Entry, Instance, Owner, Phase, Pin, Prepared, Stop};
use std::collections::{BTreeMap, BTreeSet};

/// Change one reservation atomically, comparing its previous durable value.
pub trait Journal {
    fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String>;
}

/// Creation must leave the container stopped. Start verifies the instance,
/// its limits and its readiness before returning the loopback port.
pub trait Runtime {
    fn create(&self, entry: &mut Entry) -> Result<Instance, String>;
    fn start(&self, entry: &Entry) -> Result<u16, String>;
    fn retire(&self, entry: &mut Entry, journal: &dyn Journal) -> Result<(), String>;
}

#[must_use = "prove borrower retirement and close the bundle before accepting a pass"]
pub struct Bundle<'a> {
    runtime: &'a dyn Runtime,
    journal: &'a dyn Journal,
    held: Vec<Entry>,
    ports: BTreeMap<String, u16>,
}

impl<'a> Bundle<'a> {
    pub fn acquire(
        owner: &Owner,
        runtime: &'a dyn Runtime,
        journal: &'a dyn Journal,
        names: &[String],
        memory: u64,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, String> {
        let mut bundle = Self {
            runtime,
            journal,
            held: Vec::new(),
            ports: BTreeMap::new(),
        };
        let order = names.iter().collect::<BTreeSet<_>>();
        if order.len() != names.len() || memory == 0 {
            return Err("invalid service allocation".into());
        }
        for name in order {
            if let Err(mut cause) = bundle.open(owner.intent(name, memory), &cancelled) {
                // No borrower has seen the bindings yet.
                if let Err(cleanup) = bundle.close(true) {
                    cause.push_str(&format!("; {cleanup}"));
                }
                return Err(cause);
            }
        }
        Ok(bundle)
    }

    fn open(&mut self, intent: Entry, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        let check = || {
            if cancelled() {
                Err("resource acquisition cancelled")
            } else {
                Ok(())
            }
        };
        check()?;
        let before = intent.encode()?;
        self.journal.change(None, Some(&before))?;
        self.held.push(intent);
        let entry = self.held.last_mut().expect("intent just recorded");
        let instance = self.runtime.create(entry)?;
        let bound = entry.bind(instance)?;
        self.journal.change(Some(&before), Some(&bound.encode()?))?;
        *entry = bound;
        check()?;
        let port = self.runtime.start(entry)?;
        if port == 0 {
            return Err("missing loopback port".into());
        }
        check()?;
        self.ports.insert(entry.name.clone(), port);
        Ok(())
    }

    pub fn entries(&self) -> &[Entry] {
        &self.held
    }

    pub fn ports(&self) -> &BTreeMap<String, u16> {
        &self.ports
    }

    /// Consume the only handout. If termination is uncertain, leave every
    /// handle charged for the starter or the next recovery pass.
    pub fn close(self, retired: bool) -> Result<(), String> {
        if !retired {
            return Err("resource borrower retirement is unverified".into());
        }
        let mut failures = Vec::new();
        for mut entry in self.held.into_iter().rev() {
            let result = self
                .runtime
                .retire(&mut entry, self.journal)
                .and_then(|()| self.journal.change(Some(&entry.encode()?), None));
            if let Err(why) = result {
                failures.push(format!("resource {} remains charged: {why}", entry.name));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

#[cfg(test)]
mod resource_lifecycle;

#[cfg(all(test, target_os = "linux"))]
mod live_recovery;
