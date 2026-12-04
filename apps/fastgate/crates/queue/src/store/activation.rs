//! Activate the job ledger beside v1, with both formats serialized by the old admission lock.

use super::{
    Admission, LIVE, Liveness, Store, StoreKind, check_dir, io, local, make_dir, read_small,
};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_home::atomic::{self, Written};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Instant;

mod fence;
pub(super) mod identity;
use fence::Fence;
use identity::{Live, Stable};

pub(super) const LEDGER: &str = "v2";
pub(super) const OUTPUT_LEDGER: &str = "v3";
const MANIFEST: &str = "jobs.activation";

/// Access to the v2 ledger requires a verified legacy fence on every admission transaction.
#[derive(Clone, Debug)]
pub struct JobLedger {
    root: PathBuf,
    legacy: Store,
    active: Activation,
    live: Live,
}

impl JobLedger {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn root_id(&self) -> &str {
        match &self.active {
            Activation::Installing(binding) | Activation::Active(binding) => &binding.nonce,
            Activation::Outputs(binding) => &binding.outputs.nonce,
        }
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
        if paths.read()?.as_ref() != Some(&self.active) {
            return Err(uncertain("the active job ledger manifest changed"));
        }
        if Live::read(&self.legacy, &self.root)? != self.live {
            return Err(uncertain("the open job ledger's directories were replaced"));
        }
        Fence::new(&self.legacy, self.active.fence_binding())?.verify()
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

    pub(super) fn outputs_enabled(&self) -> bool {
        matches!(&self.active, Activation::Outputs(_))
    }

    pub(super) fn require_outputs(&self, producer: &crate::model::RunId) -> Result<()> {
        if self.outputs_enabled() {
            Ok(())
        } else {
            Err(super::job_record::refused(
                producer,
                "the output ledger is not active",
            ))
        }
    }

    /// Drain the old planner before enabling durable output accounting.
    pub fn activate_outputs(&self) -> Result<JobLedger> {
        self.outputs(true)
    }

    /// Establish the current format before granting a new outer run. A nested prepare job
    /// cannot replace a format while its own parent still holds a grant there.
    pub fn outputs_for_outer_run(&self) -> Result<JobLedger> {
        if super::private_runtime().is_some() {
            return Ok(self.clone());
        }
        match self.outputs(false) {
            Ok(ledger) => Ok(ledger),
            Err(original) => Self::open_active(&self.legacy)?
                .filter(|ledger| ledger.active != self.active && ledger.outputs_enabled())
                .ok_or(original),
        }
    }

    fn outputs(&self, required: bool) -> Result<JobLedger> {
        let Activation::Active(jobs) = &self.active else {
            self.verify_active()?;
            return Ok(self.clone());
        };
        self.verify_active()?;
        let paths = Paths::for_store(&self.legacy);
        let outputs = prepare_layout(&self.legacy, &paths.v3)?;
        let ledger = self.legacy.job_ledger(
            &paths,
            Activation::Outputs(OutputBinding {
                jobs: jobs.clone(),
                outputs,
            }),
        )?;
        let end = super::staged::deadline();
        let bytes = encode(&paths.manifest, &ledger.active)?;
        let transition = super::staged::Prepared::new(paths.manifest.clone(), bytes, end, false)?;
        let a = self.admission_until(end)?;
        if let Some(why) = self.output_upgrade_blocker(&a)? {
            if required {
                return Err(uncertain(&why));
            }
            return Ok(self.clone());
        }
        if !required && self.has_live_coordinator()? {
            return Ok(self.clone());
        }
        if Live::read(&self.legacy, ledger.root())? != ledger.live {
            return Err(uncertain("the staged output ledger was replaced"));
        }
        let parent = paths
            .manifest
            .parent()
            .expect("the activation has a parent");
        transition.check_parent(Some(super::identity(parent)?))?;
        // Old v2 binaries reject the new manifest variant while still holding the common
        // admission lock. Their existing handles also require the original exact manifest.
        let installed = transition.install(true)?;
        a.release()
            .map_err(|e| io(&paths.manifest, "unlocked before flush", &e))?;
        installed.sync()?;
        ledger.verify_active()?;
        Ok(ledger)
    }

    fn output_upgrade_blocker(&self, _: &Admission) -> Result<Option<String>> {
        let current = self.store()?;
        let scan = current.scan()?;
        if let Some(run) = scan.leases.first() {
            return Ok(Some(format!(
                "format 2 still holds the lease {}",
                run.lease.run()
            )));
        }
        if !scan.retiring.is_empty() || scan.damaged.iter().any(|entry| entry.lease) {
            return Ok(Some("format 2 has a retiring or ambiguous lease".into()));
        }
        if !current.retention_ready_for_cutover()? {
            return Ok(Some("format 2 still has an unproved retained tree".into()));
        }
        // Dead entries stay in the old fenced layout.
        Ok(None)
    }

    pub(super) fn open_active(legacy: &Store) -> Result<Option<Self>> {
        let paths = Paths::for_store(legacy);
        match paths.read()? {
            Some(active @ (Activation::Active(_) | Activation::Outputs(_))) => {
                legacy.open_ledger(&paths, active).map(Some)
            }
            Some(Activation::Installing(_)) | None => Ok(None),
        }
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
    Outputs(OutputBinding),
}

impl Activation {
    fn fence_binding(&self) -> &Binding {
        match self {
            Self::Installing(binding) | Self::Active(binding) => binding,
            Self::Outputs(binding) => &binding.jobs,
        }
    }

    fn layout<'a>(&'a self, paths: &'a Paths) -> (&'a Path, &'a Binding) {
        match self {
            Self::Installing(binding) | Self::Active(binding) => (&paths.v2, binding),
            Self::Outputs(binding) => (&paths.v3, &binding.outputs),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OutputBinding {
    jobs: Binding,
    outputs: Binding,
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
    v3: PathBuf,
}

impl Paths {
    fn for_store(store: &Store) -> Self {
        let parent = store.lock.parent().expect("an admission lock has a parent");
        Self {
            manifest: parent.join(MANIFEST),
            v2: parent.join(LEDGER),
            v3: parent.join(OUTPUT_LEDGER),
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
        let binding = prepare_layout(legacy, &self.v2)?;
        let bytes = encode(&self.manifest, &Activation::Installing(binding.clone()))?;
        publish_new(&self.manifest, &bytes)?;
        Ok(binding)
    }

    fn publish(&self, active: &Activation) -> Result<()> {
        let bytes = encode(&self.manifest, active)?;
        durable(&self.manifest, atomic::write(&self.manifest, &bytes)?)
    }

    fn flush(&self) -> Result<()> {
        let parent = self.manifest.parent().expect("a manifest has a parent");
        let dir = File::open(parent).map_err(|e| io(parent, "pinned for flush", &e))?;
        super::staged::sync(&dir, parent, super::staged::deadline())
    }
}

fn prepare_layout(legacy: &Store, root: &Path) -> Result<Binding> {
    make_dir(root)?;
    local(root)?;
    for entry in entries(root)? {
        let entry = entry.map_err(|e| io(root, "listed", &e))?;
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
        let dir = root.join(name);
        make_dir(&dir)?;
        sync_directory(&dir)?;
    }
    sync_directory(root)?;
    Binding::record(legacy, root)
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
            Some(active @ (Activation::Active(_) | Activation::Outputs(_))) => {
                a.release()
                    .map_err(|e| io(&paths.manifest, "unlocked before flush", &e))?;
                if matches!(&active, Activation::Active(_)) {
                    paths.flush()?;
                }
                return self.open_ledger(&paths, active);
            }
            Some(Activation::Installing(binding)) => binding,
            None => {
                self.drain_legacy(&a)?;
                let binding = paths.prepare(self)?;
                after(Cut::Prepared)?;
                binding
            }
        };
        let state = Activation::Active(binding);
        let ledger = self.job_ledger(&paths, state)?;
        let fence = Fence::new(self, ledger.active.fence_binding())?;
        if !fence.complete()? {
            self.drain_legacy(&a)?;
            fence.publish_launch()?;
            after(Cut::Launch)?;
            fence.publish_lease()?;
            after(Cut::Lease)?;
        }
        fence.verify()?;
        fence.flush()?;
        paths.publish(&ledger.active)?;
        after(Cut::Active)?;
        Ok(ledger)
    }

    fn open_ledger(&self, paths: &Paths, active: Activation) -> Result<JobLedger> {
        let ledger = self.job_ledger(paths, active)?;
        ledger.verify_active()?;
        if matches!(&ledger.active, Activation::Outputs(_)) {
            paths.flush()?;
        }
        Ok(ledger)
    }

    fn job_ledger(&self, paths: &Paths, active: Activation) -> Result<JobLedger> {
        let (root, binding) = active.layout(paths);
        let live = Live::read(self, root)?;
        binding.bind(&live.identify(self, root)?)?;
        Ok(JobLedger {
            root: root.to_path_buf(),
            legacy: self.clone(),
            active,
            live,
        })
    }

    fn drain_legacy(&self, a: &Admission) -> Result<()> {
        let scan = self.scan()?;
        if let Some(live) = scan.leases.first() {
            return Err(Diagnostic::error(
                &code::QUEUE_CUTOVER_BUSY,
                format!(
                    "the job queue cannot activate: format 1 still holds the lease {}",
                    live.lease.run()
                ),
            )
            .into());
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
        self.reclaim(a, &scan.dead)?;
        if !self.retention_ready_for_cutover()? {
            return Err(uncertain("format 1 still has an unproved retained tree"));
        }
        Ok(())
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

#[cfg(test)]
mod outputs;
