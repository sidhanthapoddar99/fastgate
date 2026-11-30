//! Activate the job ledger beside v1, with both formats serialized by the old admission lock.

use super::{
    Admission, LIVE, Liveness, Store, StoreKind, check_dir, io, local, make_dir, read_small,
};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use fast_gate_home::atomic::{self, Written};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Instant;

mod fence;
mod identity;
use fence::Fence;
use identity::{Live, Stable};

pub(super) const LEDGER: &str = "v2";
const MANIFEST: &str = "jobs.activation";

/// Access to the v2 ledger requires a verified legacy fence on every admission transaction.
#[derive(Clone, Debug)]
pub struct JobLedger {
    root: PathBuf,
    legacy: Store,
    binding: Binding,
    live: Live,
}

impl JobLedger {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn shared_root(&self) -> &Path {
        self.legacy.root()
    }

    pub fn admission(&self) -> Result<Admission> {
        let a = self.legacy.admission()?;
        self.verify_active()?;
        Ok(a)
    }

    pub(super) fn admission_until(&self, end: Instant) -> Result<Admission> {
        self.admission_until_checked(end, &|| Ok(()))
    }

    pub(super) fn admission_until_checked(
        &self,
        end: Instant,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Admission> {
        let a = self.legacy.admission_until_checked(end, check)?;
        self.verify_active()?;
        Ok(a)
    }

    pub(super) fn legacy_for_lock(&self) -> &Store {
        &self.legacy
    }

    pub(super) fn verify_active(&self) -> Result<()> {
        let paths = Paths::for_store(&self.legacy);
        let expected = Activation::Active(self.binding.clone());
        if paths.read()?.as_ref() != Some(&expected) {
            return Err(uncertain("the active job ledger manifest changed"));
        }
        if Live::read(&self.legacy, &self.root)? != self.live {
            return Err(uncertain("the open job ledger's directories were replaced"));
        }
        Fence::new(&self.legacy, &self.binding)?.verify()
    }

    /// Use the existing lease and launcher protocols inside the fenced ledger.
    pub fn store(&self) -> Result<Store> {
        self.verify_active()?;
        Ok(Store {
            kind: StoreKind::Jobs(Box::new(self.clone())),
            root: self.root.clone(),
            lock: self.legacy.lock.clone(),
            kept: self.legacy.kept.clone(),
            pinned: self.live.job_pins.clone(),
            kept_pin: self.legacy.kept_pin,
        })
    }

    pub(super) fn open_active(legacy: &Store) -> Result<Option<Self>> {
        let paths = Paths::for_store(legacy);
        let Some(Activation::Active(binding)) = paths.read()? else {
            return Ok(None);
        };
        let ledger = legacy.job_ledger(paths.v2, binding)?;
        ledger.verify_active()?;
        Ok(Some(ledger))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(
    tag = "phase",
    content = "binding",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
enum Activation {
    Installing(Binding),
    Active(Binding),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    identity: Stable,
    nonce: String,
}

impl Binding {
    fn record(legacy: &Store, v2: &Path) -> Result<Self> {
        let nonce_path = Path::new("/proc/sys/kernel/random/uuid");
        let nonce = fs::read_to_string(nonce_path).map_err(|e| io(nonce_path, "read", &e))?;
        Ok(Self {
            identity: Live::read(legacy, v2)?.identify(legacy, v2)?,
            nonce: nonce.trim().to_owned(),
        })
    }

    fn bind(&self, actual: &Stable) -> Result<()> {
        if self.identity != *actual {
            return Err(uncertain(
                "the job ledger or its legacy ledger was replaced",
            ));
        }
        Ok(())
    }
}

struct Paths {
    manifest: PathBuf,
    v2: PathBuf,
}

impl Paths {
    fn for_store(store: &Store) -> Self {
        let parent = store.lock.parent().expect("an admission lock has a parent");
        Self {
            manifest: parent.join(MANIFEST),
            v2: parent.join(LEDGER),
        }
    }

    fn read(&self) -> Result<Option<Activation>> {
        read_small(&self.manifest)?
            .map(|bytes| {
                serde_json::from_slice(&bytes).map_err(|e| io(&self.manifest, "read", &e.into()))
            })
            .transpose()
    }

    fn prepare(&self, legacy: &Store) -> Result<Binding> {
        make_dir(&self.v2)?;
        local(&self.v2)?;
        for entry in entries(&self.v2)? {
            let entry = entry.map_err(|e| io(&self.v2, "listed", &e))?;
            let path = entry.path();
            check_dir(&path)?;
            if !entry
                .file_name()
                .to_str()
                .is_some_and(|name| LIVE.contains(&name))
                || entries(&path)?.next().is_some()
            {
                return Err(uncertain(
                    "the job ledger contains data without an activation manifest",
                ));
            }
        }
        for name in LIVE {
            let dir = self.v2.join(name);
            make_dir(&dir)?;
            sync_directory(&dir)?;
        }
        sync_directory(&self.v2)?;
        let binding = Binding::record(legacy, &self.v2)?;
        let bytes = encode(&self.manifest, &Activation::Installing(binding.clone()))?;
        publish_new(&self.manifest, &bytes)?;
        Ok(binding)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    Prepared,
    Launch,
    Lease,
    Active,
}

impl Store {
    /// Drain legacy admission and publish a durable fence before opening the job ledger.
    /// An occupied or ambiguous legacy queue refuses activation without signalling its work.
    pub fn activate_jobs(&self) -> Result<JobLedger> {
        self.activate_jobs_with(|_| Ok(()))
    }

    fn activate_jobs_with(&self, mut after: impl FnMut(Cut) -> Result<()>) -> Result<JobLedger> {
        if let StoreKind::Jobs(ledger) = &self.kind {
            ledger.verify_active()?;
            return Ok((**ledger).clone());
        }
        let a = self.admission()?;
        self.check_pinned()?;
        let paths = Paths::for_store(self);
        let binding = match paths.read()? {
            Some(Activation::Active(binding)) => {
                let ledger = self.job_ledger(paths.v2, binding)?;
                ledger.verify_active()?;
                sync_directory(paths.manifest.parent().expect("a manifest has a parent"))?;
                return Ok(ledger);
            }
            Some(Activation::Installing(binding)) => binding,
            None => {
                self.drain_legacy(&a)?;
                let binding = paths.prepare(self)?;
                after(Cut::Prepared)?;
                binding
            }
        };
        let ledger = self.job_ledger(paths.v2, binding)?;
        let fence = Fence::new(self, &ledger.binding)?;
        if !fence.complete()? {
            self.drain_legacy(&a)?;
            fence.publish_launch()?;
            after(Cut::Launch)?;
            fence.publish_lease()?;
            after(Cut::Lease)?;
        }
        fence.verify()?;
        fence.flush()?;
        let state = Activation::Active(ledger.binding.clone());
        let bytes = encode(&paths.manifest, &state)?;
        durable(&paths.manifest, atomic::write(&paths.manifest, &bytes)?)?;
        after(Cut::Active)?;
        Ok(ledger)
    }

    fn job_ledger(&self, root: PathBuf, binding: Binding) -> Result<JobLedger> {
        let live = Live::read(self, &root)?;
        binding.bind(&live.identify(self, &root)?)?;
        Ok(JobLedger {
            root,
            legacy: self.clone(),
            binding,
            live,
        })
    }

    fn drain_legacy(&self, a: &Admission) -> Result<()> {
        let scan = self.scan()?;
        if let Some(live) = scan.leases.first() {
            return Err(uncertain(&format!(
                "format 1 still holds the lease {}",
                live.lease.run()
            )));
        }
        if let Some(damaged) = scan.damaged.iter().find(|d| d.lease) {
            return Err(uncertain(&format!(
                "format 1 has an ambiguous lease {}",
                damaged.run
            )));
        }
        let run = fence::run();
        let path = self.ticket_path(&run);
        if !matches!(super::liveness(&path), Liveness::Gone | Liveness::Dead) {
            return Err(uncertain(
                "format 1 already has a waiter at the activation name",
            ));
        }
        self.reclaim(a, &scan.dead)
    }
}

pub(super) fn encode(path: &Path, record: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(record).map_err(|e| io(path, "encoded", &e.into()))
}

pub(super) fn publish_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let (created, written) = atomic::create_new(path, bytes)?;
    if !created {
        return Err(uncertain(
            "another writer already used a job activation record",
        ));
    }
    durable(path, written)
}

pub(super) fn durable(path: &Path, written: Written) -> Result<()> {
    match written {
        Written::Durable => Ok(()),
        Written::DurabilityUnknown(e) => Err(io(path, "made durable", &e)),
    }
}

fn entries(path: &Path) -> Result<fs::ReadDir> {
    fs::read_dir(path).map_err(|e| io(path, "listed", &e))
}

fn sync_directory(path: &Path) -> Result<()> {
    check_dir(path)?;
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| io(path, "flushed", &e))
}

fn uncertain(why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("the job queue cannot activate: {why}"),
    ))
}

#[cfg(test)]
mod tests;
