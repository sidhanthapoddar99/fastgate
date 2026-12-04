//! A granted lease, as its holder sees it: what it may use, and the variables that tell its tools.

use crate::model::{self, RunId};
use crate::store::{LeaseFile, Liveness, Store};
use std::time::Duration;

mod compiler;

/// The variable that names the lease a process runs under, so a fastgate started inside it
/// takes no second share of the machine.
pub const LEASE_ENV: &str = "FASTGATE_LEASE";

/// The variable that lists the lease's slots, as `name=count` joined by `,`.
pub const SLOTS_ENV: &str = "FASTGATE_LEASE_SLOTS";

/// The variable that gives the lease's threads.
pub const THREADS_ENV: &str = "FASTGATE_LEASE_THREADS";

/// The variable that gives the lease's memory in bytes.
pub const MEMORY_ENV: &str = "FASTGATE_LEASE_MEMORY";

/// Build-tool variables supplied with the verified width unless a command config overrides one.
pub const TOOL_WIDTH_ENV_NAMES: [&str; 5] = [
    "CARGO_BUILD_JOBS",
    "NEXTEST_TEST_THREADS",
    "RUST_TEST_THREADS",
    "CMAKE_BUILD_PARALLEL_LEVEL",
    "CTEST_PARALLEL_LEVEL",
];

/// Every variable supplied by a verified lease. The slots binding is optional.
pub const LEASE_ENV_NAMES: [&str; 9] = {
    let [cargo, nextest, rust, cmake, ctest] = TOOL_WIDTH_ENV_NAMES;
    [
        LEASE_ENV,
        THREADS_ENV,
        MEMORY_ENV,
        cargo,
        nextest,
        rust,
        cmake,
        ctest,
        SLOTS_ENV,
    ]
};

/// A share of the machine. Its starter holds it while this value lives; the run's command, launched
/// through [`Lease::launch`], holds it while any process of the run's slice, or without systemd of
/// its launcher's process group, lives.
#[derive(Debug)]
pub struct Lease {
    pub(crate) store: Store,
    pub(crate) launcher: Option<Vec<std::ffi::OsString>>,
    /// The destination whose ancestors were charged at admission.
    pub(crate) slice: Option<crate::scope::Slice>,
    record: model::Lease,
    /// `None` for the lease of an enclosing run, taken over rather than granted.
    pub(crate) file: Option<LeaseFile>,
    /// Slots and locks this process claimed under an enclosing run that did not hold them. Each is
    /// a lease of no threads and no memory, released with the run.
    claim_files: Vec<LeaseFile>,
    /// Claims of this registration already charged to the enclosing run.
    covered_claims: Vec<model::Ask>,
    waited: Duration,
    /// The floor its command keeps while it runs; `None` for an enclosing run's lease.
    pub(crate) watch: Option<crate::launch::Watch>,
}

impl Lease {
    pub(crate) fn held(
        queue: &crate::Queue,
        record: model::Lease,
        file: LeaseFile,
        waited: Duration,
        floor: u64,
    ) -> Self {
        let watch = crate::launch::Watch {
            floor,
            meminfo: queue.meminfo.clone(),
        };
        Self {
            store: queue.store.clone(),
            launcher: queue.launcher.clone(),
            slice: None,
            record,
            file: Some(file),
            claim_files: Vec::new(),
            covered_claims: Vec::new(),
            waited,
            watch: Some(watch),
        }
    }

    /// Explicitly releases the starter's locks. A live command tree still holds its lease.
    pub fn release(self) -> std::io::Result<()> {
        self.file
            .into_iter()
            .chain(self.claim_files)
            .try_for_each(LeaseFile::release)
    }

    pub fn run(&self) -> &RunId {
        self.record.run()
    }

    pub fn store(&self) -> &crate::Store {
        &self.store
    }

    /// Keep this lease's exact retirement proof for a dependent resource owner.
    pub fn retain_tree(&self) -> fastgate_diag::Result<()> {
        self.store.retain_tree(&self.registration())
    }

    pub fn is_speculative(&self) -> bool {
        self.record.ticket.who.class == model::Class::Speculative
    }

    /// Whether foreground admission cancelled this exact speculative grant.
    pub fn foreground_preempted(&self) -> fastgate_diag::Result<bool> {
        if self.is_inherited() || !self.is_speculative() {
            return Ok(false);
        }
        self.store.foreground_preempted(&self.registration())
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

    /// Whether starting this grant will create an owned scope.
    pub fn has_owned_scope(&self) -> bool {
        !self.is_inherited() && self.slice.is_some()
    }

    /// A native case can request the lease it already holds. The caller still has to
    /// verify the nearest scoped grant and check the nested request's limits.
    pub(crate) fn case_shares_grant(&self) -> bool {
        use fastgate_process::process::capture::CASE_LEASE_ENV;
        std::env::var(CASE_LEASE_ENV).is_ok_and(|run| run == self.run().as_str())
    }

    /// This grant is independently charged to a verified enclosing application grant.
    pub fn is_child_allocation(&self) -> bool {
        self.record.ticket.allocation_parent().is_some()
    }

    /// The target of the exact application grant that funds this child allocation.
    pub fn application_parent_target(&self) -> fastgate_diag::Result<Option<String>> {
        let Some(parent) = self.record.ticket.earlier_allocation_parent() else {
            return Ok(None);
        };
        let lease = self
            .store
            .read_lease(&self.store.lease_path(&parent.run))?
            .filter(|lease| lease.ticket.registration() == *parent)
            .ok_or_else(|| {
                Box::new(fastgate_diag::Diagnostic::error(
                    &fastgate_diag::codes::queue::COMMAND_NOT_RUN,
                    "the child's allocation parent grant is absent or changed",
                ))
            })?;
        Ok(lease
            .ticket
            .needs
            .iter()
            .any(|need| need == model::APPLICATION_GRANT)
            .then_some(lease.ticket.who.target))
    }

    /// This grant was allocated for an explicit queue command and is available to its children.
    pub fn is_explicit_share(&self) -> bool {
        self.record.ticket.explicit_share()
    }

    /// The slice of the verified enclosing registration, when it has one.
    pub fn enclosing_slice(&self) -> fastgate_diag::Result<Option<std::path::PathBuf>> {
        if !self.is_inherited() {
            return Ok(None);
        }
        let record = self
            .store
            .registered_launch(&self.record.ticket.registration())?;
        Ok(record.slice_dir)
    }

    /// Confirm that an unwrapped producer will inherit this launch's owned memory guard.
    pub fn verify_capture_scope(&self) -> fastgate_diag::Result<()> {
        let record = self
            .store
            .registered_launch(&self.record.ticket.registration())?;
        verify_capture_scope(record, self.memory())
    }

    /// A reusable check for starting another producer under this verified lease.
    pub fn work_check(
        &self,
    ) -> impl Fn(
        bool,
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>
    + use<> {
        self.capture_check(false)
    }

    /// The producer gate can also verify the enclosing scope that direct captures inherit.
    pub fn capture_check(
        &self,
        direct: bool,
    ) -> impl Fn(
        bool,
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>
    + use<> {
        let store = self.store.clone();
        let registration = self.record.ticket.registration();
        let watch = crate::launch::Watch::for_lease(&self.record);
        let memory = self.memory();
        let inherited = self.is_inherited();
        move |wait_for_memory, deadline, authorize| {
            let admission = crate::launch::check_start(
                deadline,
                wait_for_memory,
                |deadline| {
                    let disk = store.disk_observation(&registration)?;
                    let admission = store.admission_for_start(deadline)?;
                    let record = store.registered_launch(&registration)?;
                    store.resources_allow_start(&registration, &watch, &disk, inherited)?;
                    if direct && !wait_for_memory {
                        verify_capture_scope(record, memory)?;
                    }
                    Ok(admission)
                },
                || Ok(()),
            )?;
            crate::launch::check_time(deadline, None)?;
            let result = authorize();
            admission
                .release()
                .map_err(|e| crate::store::io(store.root(), "unlocked", &e))?;
            result
        }
    }

    /// Registers a runner's already-claimed scratch directory for its enclosing temp budget.
    pub fn register_scratch(&self, path: &std::path::Path) -> fastgate_diag::Result<()> {
        crate::launch::temp::register_scratch(&self.record.ticket.registration(), path)
            .map_err(|e| crate::store::io(path, "registered for RAM accounting", &e))
    }

    /// Keep the tool's temporary files until the launcher has retired every process in its scope.
    pub fn tool_scratch(&self) -> std::io::Result<std::path::PathBuf> {
        crate::launch::temp::tool_scratch(&self.registration())
    }

    pub fn record(&self) -> &model::Lease {
        &self.record
    }

    /// Exclude the active ledger and RAM output root from generation readers.
    pub fn reader_excluded_roots(&self) -> [std::path::PathBuf; 2] {
        [
            self.store.root().to_owned(),
            crate::launch::output_ram_path(),
        ]
    }

    pub fn registration(&self) -> model::Registration {
        self.record.ticket.registration()
    }

    /// The record and the file of a lease this process was granted.
    pub(crate) fn into_parts(self) -> Option<(model::Lease, LeaseFile)> {
        Some((self.record, self.file?))
    }

    pub(crate) fn set_covered_claims(&mut self, claims: Vec<model::Ask>) {
        self.covered_claims = claims;
    }

    pub(crate) fn hold_claim(&mut self, file: LeaseFile) {
        self.claim_files.push(file);
    }

    fn held_asks(&self) -> impl Iterator<Item = &model::Ask> {
        std::iter::once(&self.record.ticket.ask).chain(&self.covered_claims)
    }

    pub fn holds_exclusive_lock(&self, name: &str) -> bool {
        self.held_asks()
            .any(|ask| ask.locks.get(name) == Some(&model::LockMode::Exclusive))
    }

    /// The variables a run's tools read their width from, and the lease's own name.
    pub fn env(&self) -> Vec<(String, String)> {
        let threads = self.threads();
        let mut slots = std::collections::BTreeMap::<&str, u32>::new();
        for (name, slot) in self.held_asks().flat_map(|a| &a.slots) {
            let count = slots.entry(name).or_default();
            *count = count.saturating_add(slot.taken(threads));
        }
        let slots: Vec<_> = slots
            .into_iter()
            .map(|(name, n)| format!("{name}={n}"))
            .collect();
        let width = threads.to_string();
        LEASE_ENV_NAMES
            .into_iter()
            .filter_map(|name| {
                let value = match name {
                    LEASE_ENV => self.run().to_string(),
                    MEMORY_ENV => self.memory().to_string(),
                    SLOTS_ENV if slots.is_empty() => return None,
                    SLOTS_ENV => slots.join(","),
                    _ => width.clone(),
                };
                Some((name.to_owned(), value))
            })
            .collect()
    }
}

fn verify_capture_scope(
    record: crate::store::LaunchRecord,
    memory: u64,
) -> fastgate_diag::Result<()> {
    let Some(dir) = record.slice_dir else {
        return Ok(()); // The capture performs the no-swap check for a fallback lease.
    };
    let verify = || -> Result<(), String> {
        if !crate::machine::cgroup::own()
            .map_err(|d| d.cause)?
            .starts_with(&dir)
        {
            return Err("the capture is outside its enclosing lease's slice".into());
        }
        let _pinned = record.slice_ownership.pin(&dir)?;
        crate::scope::verify_memory_cap(&dir, memory).map(|_| ())
    };
    verify().map_err(|why| {
        fastgate_diag::Diagnostic::error(&fastgate_diag::codes::queue::COMMAND_NOT_RUN, why).into()
    })
}

/// The lease this process already runs under: the one `FASTGATE_LEASE` names, when it is alive and
/// this process is part of it, by running inside its slice, or without systemd in its launcher's
/// process group. A variable
/// left over from elsewhere is ignored. The lease is read as admission reads it, so one in a format
/// this fastgate does not read is FG8003, never taken on trust.
pub(crate) fn inherited(queue: &crate::Queue) -> fastgate_diag::Result<Option<Lease>> {
    let store = &queue.store;
    let Some(run) = std::env::var(LEASE_ENV)
        .ok()
        .and_then(|r| RunId::new(&r).ok())
    else {
        return Ok(None);
    };
    let path = store.lease_path(&run);
    match store.lease_liveness(&path) {
        Liveness::Alive => {}
        Liveness::Unknown(why) => {
            return Err(Box::new(fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::queue::UNREADABLE_ENTRY,
                format!("whether the enclosing run {run} still runs cannot be told: {why}"),
            )));
        }
        Liveness::Dead | Liveness::Gone | Liveness::Retiring => return Ok(None),
    }
    let Some(launch) = store.launch_record(&run)? else {
        return Err(Box::new(fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::queue::UNREADABLE_ENTRY,
            format!("enclosing run {run} has no launch record"),
        )));
    };
    // Where this process runs must be read: a nested run that took itself for a new one would
    // wait on its own run's share.
    let in_slice = match &launch.slice_dir {
        Some(dir) => crate::machine::cgroup::own()?.starts_with(dir),
        None => false,
    };
    let in_group = crate::machine::group::within(&launch).map_err(|why| {
        fastgate_diag::Diagnostic::error(&fastgate_diag::codes::queue::UNREADABLE_ENTRY, why)
    })?;
    if !in_slice && !in_group {
        let pgid = rustix::process::getpgrp().as_raw_nonzero().get() as u32;
        if launch.group.is_some_and(|(group, _)| group == pgid) {
            return Err(Box::new(fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::queue::UNREADABLE_ENTRY,
                format!(
                    "run {run} still holds this process group, but its launcher ancestry cannot be verified"
                ),
            )));
        }
        return Ok(None);
    }
    let Some(record) = store.read_lease(&path)? else {
        return Ok(None);
    };
    Ok(Some(Lease {
        store: store.clone(),
        launcher: queue.launcher.clone(),
        slice: None,
        record,
        file: None,
        claim_files: Vec::new(),
        covered_claims: Vec::new(),
        waited: Duration::ZERO,
        watch: None,
    }))
}

impl crate::Queue {
    /// Verify a broker setup process belongs to this registration's owned tree.
    pub fn owns_current_process(&self, run: &crate::RunId) -> fastgate_diag::Result<bool> {
        let Some(lease) = self.enclosing()? else {
            return Ok(false);
        };
        Ok(lease.run() == run)
    }

    /// Verify a warm server's peer belongs to the exact live queue grant.
    pub fn owns_tool_peer(
        &self,
        run: &crate::RunId,
        pid: u32,
        project: &str,
        tool: &str,
        lock: &str,
    ) -> fastgate_diag::Result<bool> {
        let _admission = self.store.admission()?;
        let path = self.store.lease_path(run);
        let Some(record) = self.store.read_lease(&path)? else {
            return Ok(false);
        };
        if record.ticket.who.project != project
            || record.ticket.who.target != tool
            || record.ticket.ask.locks.get(lock) != Some(&model::LockMode::Exclusive)
            || !matches!(self.store.lease_liveness(&path), Liveness::Alive)
        {
            return Ok(false);
        }
        let launch = self
            .store
            .registered_launch(&record.ticket.registration())?;
        let Some(slice) = &launch.slice_dir else {
            return Ok(false);
        };
        let _pinned = launch.slice_ownership.pin(slice).map_err(|why| {
            fastgate_diag::Diagnostic::error(&fastgate_diag::codes::queue::UNREADABLE_ENTRY, why)
        })?;
        let peer = crate::machine::cgroup::process(pid)?;
        Ok(peer.starts_with(slice))
    }

    /// Identify a peer inside the caller's verified enclosing scope.
    pub fn inherited_peer(&self, pid: u32) -> fastgate_diag::Result<Option<crate::RunId>> {
        let Some(parent) = self.enclosing()? else {
            return Ok(None);
        };
        let Some(slice) = parent.enclosing_slice()? else {
            return Ok(None);
        };
        let _admission = self.store.admission()?;
        let launch = self.store.registered_launch(&parent.registration())?;
        let _pinned = launch.slice_ownership.pin(&slice).map_err(|why| {
            fastgate_diag::Diagnostic::error(&fastgate_diag::codes::queue::UNREADABLE_ENTRY, why)
        })?;
        let peer = crate::machine::cgroup::process(pid)?;
        Ok(peer.starts_with(slice).then(|| parent.run().clone()))
    }
}
