//! A granted lease, as its holder sees it: what it may use, the variables that tell its tools,
//! and the cgroup that measures it.

use crate::model::{self, RunId};
use crate::store::{LeaseFile, Liveness, Store, liveness};
use std::path::Path;
use std::time::Duration;

/// The variable that names the lease a process runs under, so a fast-gate started inside it
/// takes no second share of the machine.
pub const LEASE_ENV: &str = "FASTGATE_LEASE";

/// The variable that lists the lease's slots, as `name=count` joined by `,`.
pub const SLOTS_ENV: &str = "FASTGATE_LEASE_SLOTS";

/// The variable that gives the lease's threads.
pub const THREADS_ENV: &str = "FASTGATE_LEASE_THREADS";

/// The variable that gives the lease's memory in bytes.
pub const MEMORY_ENV: &str = "FASTGATE_LEASE_MEMORY";

/// The variable that gives the number of the descriptor that holds the lease, in every process
/// of the run.
pub const LEASE_FD_ENV: &str = "FASTGATE_LEASE_FD";

/// A share of the machine. The lease lasts until every process its holder starts has exited:
/// dropping this value closes only the holder's own descriptor.
#[derive(Debug)]
pub struct Lease {
    store: Store,
    record: model::Lease,
    file: Option<LeaseFile>,
    waited: Duration,
}

impl Lease {
    pub(crate) fn held(
        store: Store,
        record: model::Lease,
        file: LeaseFile,
        waited: Duration,
    ) -> Self {
        Self {
            store,
            record,
            file: Some(file),
            waited,
        }
    }

    pub fn run(&self) -> &RunId {
        self.record.run()
    }

    pub fn threads(&self) -> u32 {
        self.record.grant.threads
    }

    pub fn memory(&self) -> u64 {
        self.record.grant.memory
    }

    /// How long the run waited for its turn.
    pub fn waited(&self) -> Duration {
        self.waited
    }

    /// Whether this is the lease of an enclosing run, taken over rather than granted.
    pub fn is_inherited(&self) -> bool {
        self.file.is_none()
    }

    pub fn record(&self) -> &model::Lease {
        &self.record
    }

    /// The variables a run's tools read their width from, and the lease's own name.
    pub fn env(&self) -> Vec<(String, String)> {
        let n = self.threads().to_string();
        let mut env = vec![
            (LEASE_ENV.to_owned(), self.run().to_string()),
            ("FASTGATE_LEASE_THREADS".to_owned(), n.clone()),
            (
                "FASTGATE_LEASE_MEMORY".to_owned(),
                self.memory().to_string(),
            ),
            ("CARGO_BUILD_JOBS".to_owned(), n.clone()),
            ("NEXTEST_TEST_THREADS".to_owned(), n.clone()),
            ("CMAKE_BUILD_PARALLEL_LEVEL".to_owned(), n.clone()),
            ("CTEST_PARALLEL_LEVEL".to_owned(), n),
        ];
        if let Some(file) = &self.file {
            use std::os::fd::AsRawFd;
            env.push((LEASE_FD_ENV.to_owned(), file.file().as_raw_fd().to_string()));
        }
        let slots = &self.record.ticket.ask.slots;
        if !slots.is_empty() {
            let list: Vec<String> = slots
                .iter()
                .map(|(n, s)| format!("{n}={}", s.taken(self.threads())))
                .collect();
            env.push((SLOTS_ENV.to_owned(), list.join(",")));
        }
        env
    }

    /// Names the cgroup that measures the run's process tree, so admission counts what it really
    /// uses rather than its estimate.
    pub fn set_cgroup(&mut self, cgroup: &Path) -> fast_gate_diag::Result<()> {
        if self.file.is_some() {
            self.store.set_cgroup(self.run(), cgroup)?;
            self.record.cgroup = Some(cgroup.to_path_buf());
        }
        Ok(())
    }

    /// The lease file, which the run's processes hold open.
    pub fn file(&self) -> Option<&LeaseFile> {
        self.file.as_ref()
    }

    /// Runs `start` with the lease's descriptor closed to new programs, so a process `start`
    /// launches, such as a shared server meant to outlive the run, does not hold the run's share
    /// of the machine after the run ends. Other threads that start programs meanwhile leave it
    /// out too. A process that inherited the lease finds its descriptor in `FASTGATE_LEASE_FD`,
    /// and can start such a server through a launcher that passes no descriptors on, such as
    /// `systemd-run --user`.
    pub fn outside<R>(&self, start: impl FnOnce() -> R) -> fast_gate_diag::Result<R> {
        let Some(file) = &self.file else {
            return Ok(start());
        };
        let set = |flags| {
            rustix::io::fcntl_setfd(file.file(), flags)
                .map_err(|e| crate::store::io(file.path(), "changed", &e.into()))
        };
        set(rustix::io::FdFlags::CLOEXEC)?;
        let out = start();
        set(rustix::io::FdFlags::empty())?;
        Ok(out)
    }
}

/// The lease this process already runs under: the one `FASTGATE_LEASE` names, when it is alive
/// and this process holds it open. A variable left over from elsewhere is ignored.
pub(crate) fn inherited(store: &Store) -> fast_gate_diag::Result<Option<Lease>> {
    let Some(run) = std::env::var(LEASE_ENV)
        .ok()
        .and_then(|r| RunId::new(&r).ok())
    else {
        return Ok(None);
    };
    let path = store.root().join("leases").join(format!("{run}.json"));
    if liveness(&path)? != Liveness::Alive || !held_here(&path) {
        return Ok(None);
    }
    let text = std::fs::read(&path).map_err(|e| crate::store::io(&path, "read", &e))?;
    let Ok(record) = serde_json::from_slice::<model::Lease>(&text) else {
        return Ok(None);
    };
    Ok(Some(Lease {
        store: store.clone(),
        record,
        file: None,
        waited: Duration::ZERO,
    }))
}

/// Whether this process has `path` open.
fn held_here(path: &Path) -> bool {
    crate::machine::procs::has_open(std::process::id(), path)
}
