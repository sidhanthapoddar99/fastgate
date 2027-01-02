//! A granted lease, as its holder sees it: what it may use, and the variables that tell its tools.

mod external;
mod growth;
pub use growth::{CapacityEvents, LOOKS_AGAIN, Use};

use crate::store::{LaunchRecord, LeaseFile, Liveness, Store};
use fastgate_base::RunId;
use fastgate_base::process::Identity;
use fastgate_base::widths::Widths;
use fastgate_exec::isolation::Backend;
use fastgate_exec::isolation::handle::{Handle, Membership};
use fastgate_exec::process::owned::WorkPhase;
use fastgate_exec::process::room::{Told, Wait};
use fastgate_schedule::model;
use std::time::Duration;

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
    /// Original durable thread grant in `leases/<run>.json`, before any live growth.
    granted_threads: u32,
    /// The larger memory grant this suite could get alone. Only the admitting starter can retry it.
    pub unsplit: Option<u64>,
    /// Why resources of ended runs still hold their share, which this run tried to end while it
    /// waited.
    pub not_ended: Vec<fastgate_diag::Diagnostic>,
    /// The verified slice ceiling. The durable grant includes any external services too.
    runner_memory: std::sync::atomic::AtomicU64,
    /// Bytes of the grant split off outside the runner's slice for independently capped services.
    external_memory: u64,
    raises: std::sync::Mutex<growth::Raises>,
    /// The question for a higher limit that systemd still owes an answer to.
    raising: std::sync::Mutex<crate::scope::Raising>,
    /// `None` for the lease of an enclosing run, taken over rather than granted.
    pub(crate) file: Option<LeaseFile>,
    /// Slots this process claimed under an enclosing run that did not hold them. Each is a lease of no
    /// threads and no memory, released with the run.
    claim_files: Vec<LeaseFile>,
    /// Claims of this registration already charged to the enclosing run.
    covered_claims: Vec<model::Ask>,
    /// What this process writes to beside the disks of the enclosing run, by its own claims.
    claimed_disks: Vec<model::DiskPolicy>,
    waited: Duration,
    /// Whether this process is the lease's command, by its launch receipt.
    pub(crate) own_command: bool,
    /// The floor its command keeps while it runs; `None` for an enclosing run's lease.
    pub(crate) watch: Option<crate::launch::Watch>,
    /// Whether its command gives way to the other programs of the machine.
    pub(crate) low: bool,
    /// The threads the verified enclosing registration still had when this was read, where they
    /// are fewer than its grant.
    remaining: Option<u32>,
}

impl Lease {
    /// Whether a grant still covers a request after the caller chose its checks again.
    pub fn covers(&self, request: &fastgate_schedule::Request) -> bool {
        let (ticket, ask) = (&self.record().ticket, &request.ask);
        ask.memory <= self.memory()
            && ask.threads_min <= self.threads()
            && (&ask.slots, &ask.shared_memory) == (&ticket.ask.slots, &ticket.ask.shared_memory)
            && (request.cap, request.checkout_cap) == (ticket.cap, ticket.checkout_cap)
    }

    /// Permanently return CPU capacity this run can no longer use. Keep the original
    /// grant for worker verification, memory accounting and the locked lease file.
    pub fn narrow(&self, remaining: u32) -> fastgate_diag::Result<()> {
        if remaining == 0
            || self.is_child_allocation()
            || self.is_explicit_share()
            || !self.record.ticket.ask.slots.is_empty()
        {
            return Ok(());
        }
        let admission = self.store.admission()?;
        let registration = self.registration();
        let mut record = self.store.registered_launch(&registration)?;
        if record.registered == Some(registration.seq)
            && remaining < record.charged_width(self.granted_threads)
        {
            let total = record.total_memory(&self.record)?;
            let held = (self.granted_threads, total);
            record.set_width((record.expanded_threads, Some(remaining)), held, None);
            self.store.write_launch(&admission, self.run(), &record)?;
        }
        Ok(())
    }

    /// The most threads the run may ever use on the memory it has.
    pub fn width_limit(&self) -> u32 {
        self.record.width_limit(self.runner_memory())
    }

    /// The threads that are left of the grant: fewer than it once the run gave some to another.
    pub fn threads_left(&self) -> u32 {
        self.remaining
            .map_or(self.threads(), |left| left.min(self.threads()))
    }

    /// Original durable thread grant in the lease file, before any live growth.
    pub fn granted_threads(&self) -> u32 {
        self.granted_threads
    }

    /// Reads confirmed live growth from the launch record, updates this handle's runner memory,
    /// and returns the current funded thread width.
    pub fn sync_growth(&self) -> fastgate_diag::Result<u32> {
        let record = self.store.registered_launch(&self.registration())?;
        let runner = self.sync_runner_memory(&record)?;
        let funded = self.record.recorded_limit(runner);
        Ok(record.charged_width(self.granted_threads).min(funded))
    }

    /// Only a confirmed increase changes what the runner can spend. Promises stay out.
    fn sync_runner_memory(&self, record: &LaunchRecord) -> fastgate_diag::Result<u64> {
        if record.expanded_memory.is_none() {
            return Ok(self.runner_memory());
        }
        let runner = record
            .total_memory(&self.record)?
            .saturating_sub(self.external_memory);
        self.runner_memory
            .store(runner, std::sync::atomic::Ordering::Release);
        Ok(runner)
    }

    /// The width to pair with a whole run's memory. A service run with a slice can prove a wider
    /// grant while its tests run. Never learn a loan, a promise, or a width it gave up for a peer.
    /// Without a slice (including macOS), keep the starting grant.
    pub fn held_threads(&self) -> Option<u32> {
        let record = self.store.registered_launch(&self.registration()).ok()?;
        if record.gave_way {
            return None;
        }
        if record.slice_dir.is_some()
            && record.external_memory.is_some()
            && !record.borrowed
            && record.promised_memory.is_none()
        {
            return record.effective_width(&self.record).ok();
        }
        Some(self.granted_threads)
    }

    /// The most threads that the run had at once: its grant, and what it got beside that.
    pub fn most_threads(&self) -> u32 {
        let widths = self.widths().into_iter().flat_map(|widths| widths.entries);
        let had = widths.map(|width| width.threads).max();
        had.unwrap_or(0).max(self.threads())
    }

    /// What the run that owns this lease held since it began to wait, on the boot clock. `None` when
    /// its record cannot tell.
    pub fn widths(&self) -> Option<Widths> {
        let record = self.store.registered_launch(&self.registration()).ok()?;
        let mut widths = record.widths;
        let services = self.external_memory();
        if services > 0 {
            for width in &mut widths.entries {
                if width.memory_bytes > services {
                    width.runner_memory_bytes = Some(width.memory_bytes - services);
                    width.service_memory_bytes = Some(services);
                }
            }
        }
        (!widths.is_empty()).then_some(widths)
    }

    /// Whether the run had more threads than its grant at some time, or its record cannot tell.
    pub fn borrowed(&self) -> bool {
        let record = self.store.registered_launch(&self.registration());
        record.map_or(true, |record| record.borrowed)
    }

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
        let granted_threads = record.grant.threads;
        Self {
            store: queue.store.clone(),
            launcher: queue.launcher.clone(),
            slice: None,
            granted_threads,
            unsplit: None,
            not_ended: Vec::new(),
            runner_memory: record.grant.memory.into(),
            external_memory: 0,
            raises: Default::default(),
            raising: Default::default(),
            record,
            file: Some(file),
            claim_files: Vec::new(),
            covered_claims: Vec::new(),
            claimed_disks: Vec::new(),
            waited,
            own_command: false,
            watch: Some(watch),
            low: queue.low,
            remaining: None,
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

    /// A new file for what this run's starter hands the processes it starts, which only this
    /// account can read. It goes when it drops, and one that a killed starter left goes when the
    /// queue sets the run's lease aside.
    pub fn hand_over(&self) -> std::io::Result<tempfile::NamedTempFile> {
        tempfile::Builder::new()
            .prefix(&format!("{}+", self.run()))
            .suffix(crate::store::HANDED)
            .tempfile_in(std::path::absolute(self.store.dir("launch"))?)
    }

    pub fn threads(&self) -> u32 {
        self.record.grant.threads
    }

    /// The full charge held in the queue, including any external services.
    pub fn memory(&self) -> u64 {
        self.record.grant.memory
    }

    /// How long the run waited for admission.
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
        std::env::var(fastgate_base::env::CASE_LEASE_ENV)
            .is_ok_and(|run| run == self.run().as_str())
    }

    /// This grant is independently charged to a verified enclosing application grant.
    pub fn is_child_allocation(&self) -> bool {
        self.record.ticket.allocation_parent().is_some()
    }

    /// This grant was allocated for an explicit queue command and is available to its children.
    pub fn is_explicit_share(&self) -> bool {
        self.record.ticket.explicit_share()
    }

    /// The CPU class the run's own unit is weighted for.
    pub(crate) fn cpu_class(&self) -> fastgate_exec::isolation::types::CpuClass {
        crate::launch::cpu_class(self.record.ticket.who.class, self.low)
    }

    /// Whether the lease ends with this process, because the launcher started it and waits for it.
    /// Any other holder, such as a run in a shell that holds the lease, can end long before it.
    pub fn is_own_command(&self) -> bool {
        self.own_command
    }

    /// The limits the lease's own slice at `root` holds, read back against what the lease allows.
    pub fn slice_applied(&self, root: &std::path::Path) -> fastgate_exec::capabilities::Applied {
        let record = self.store.registered_launch(&self.registration());
        let most = record.and_then(|record| record.most_allowed(&self.record));
        crate::machine::units::systemd::lease::applied(
            root,
            most.unwrap_or_else(|_| self.runner_memory()),
            crate::scope::weight(self.cpu_class()),
        )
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

    /// Whether the verified enclosing registration's launcher holds a unit of its own for life, a
    /// session or a Job, so the run's limits are that unit's; a slice or a process group is not
    /// such a unit.
    pub fn held_unit(&self) -> fastgate_diag::Result<bool> {
        Ok(self.held_unit_handle()?.is_some())
    }

    /// The unit the verified enclosing registration's launcher holds for life, as
    /// [`Self::held_unit`] tells it, so a check can read the unit's own counts.
    pub fn held_unit_handle(&self) -> fastgate_diag::Result<Option<Handle>> {
        Ok(self
            .enclosing_unit_handle()?
            .filter(|unit| unit.holder().is_some()))
    }

    /// The verified enclosing registration's unit, including a run slice or a process group.
    pub fn enclosing_unit_handle(&self) -> fastgate_diag::Result<Option<Handle>> {
        if !self.is_inherited() {
            return Ok(None);
        }
        let record = self
            .store
            .registered_launch(&self.record.ticket.registration())?;
        Ok(crate::store::LaunchPhase::read(&record).unit().cloned())
    }

    /// Confirm that an unwrapped producer will inherit this launch's owned memory guard.
    pub fn verify_capture_scope(&self) -> fastgate_diag::Result<()> {
        let record = self.store.registered_launch(&self.registration())?;
        verify_capture_scope(record, &self.record)
    }

    /// A reusable check for starting another producer under this verified lease.
    pub fn work_check(
        &self,
    ) -> impl Fn(
        WorkPhase,
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>
    + use<> {
        self.capture_check(false, |_| {})
    }

    /// Like [`Self::work_check`], for a run that is shown: `tell` hears of a start that waits for
    /// room, and the start ends as cancelled at its next try once `stop` says that the run no
    /// longer wants it.
    pub fn work_check_telling<S: Fn() -> bool, T: Fn(Told<'_>)>(
        &self,
        stop: S,
        tell: T,
    ) -> impl Fn(
        WorkPhase,
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>
    + use<S, T> {
        self.checked(false, self.disks(), stop, tell)
    }

    /// The producer gate can also verify the enclosing scope that direct captures inherit. `tell` hears
    /// of a start that waits for room.
    pub fn capture_check<T: Fn(Told<'_>)>(
        &self,
        direct: bool,
        tell: T,
    ) -> impl Fn(
        WorkPhase,
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>
    + use<T> {
        self.checked(direct, self.disks(), || false, tell)
    }

    /// The check for a command that ends a service. It needs no room on a disk.
    pub fn stop_check(
        &self,
    ) -> impl Fn(
        WorkPhase,
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>
    + use<> {
        self.checked(true, Vec::new(), || false, |_| {})
    }

    fn checked<S: Fn() -> bool, T: Fn(Told<'_>)>(
        &self,
        direct: bool,
        disks: Vec<model::DiskPolicy>,
        stop: S,
        tell: T,
    ) -> impl Fn(
        WorkPhase,
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>
    + use<S, T> {
        let store = self.store.clone();
        let registration = self.record.ticket.registration();
        let watch = crate::launch::Watch::for_lease(&self.record);
        let lease = self.record.clone();
        let inherited = self.is_inherited();
        let looks = crate::disk::Looks::default();
        move |phase, deadline, authorize| {
            if phase == WorkPhase::Case {
                looks.now_and_then(&disks)?;
                return authorize();
            }
            looks.now(&disks)?;
            let mut wait = Wait::new(&tell);
            let waits = phase == WorkPhase::Preflight;
            let admission = crate::launch::check_start_until(
                deadline,
                waits.then_some(&mut wait),
                &stop,
                |deadline| {
                    let admission = store.admission_for_start(deadline)?;
                    let record = store.registered_launch(&registration)?;
                    store.resources_allow_start(&registration, &watch, inherited)?;
                    if direct && !waits {
                        verify_capture_scope(record, &lease)?;
                    }
                    Ok(admission)
                },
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

    pub fn record(&self) -> &model::Lease {
        &self.record
    }

    pub fn registration(&self) -> model::Registration {
        self.record.ticket.registration()
    }

    /// A reader of this lease's cancel mark that outlives the lease, for a watcher thread.
    pub fn cancel_probe(&self) -> CancelProbe {
        CancelProbe {
            store: self.store.clone(),
            registration: self.registration(),
        }
    }

    /// The record and the file of a lease this process was granted.
    pub(crate) fn into_parts(self) -> Option<(model::Lease, LeaseFile)> {
        Some((self.record, self.file?))
    }

    pub(crate) fn set_covered_claims(&mut self, claims: Vec<model::Ask>) {
        self.covered_claims = claims;
    }

    /// Keeps a claim made under this lease, and the disks that it was made for.
    pub(crate) fn hold_claim(&mut self, file: LeaseFile, disk: Option<model::DiskPolicy>) {
        self.claim_files.push(file);
        self.claimed_disks.extend(disk);
    }

    /// Every disk that this process writes to under the lease.
    fn disks(&self) -> Vec<model::DiskPolicy> {
        let own = self.record.ticket.disk.iter();
        own.chain(&self.claimed_disks).cloned().collect()
    }

    fn held_asks(&self) -> impl Iterator<Item = &model::Ask> {
        std::iter::once(&self.record.ticket.ask).chain(&self.covered_claims)
    }

    /// The variables a run's tools read their width from, and the lease's own name.
    pub fn env(&self) -> Vec<(String, String)> {
        self.env_on(self.threads())
    }

    /// The same for work that has only so many of its `threads`.
    pub fn env_on(&self, threads: u32) -> Vec<(String, String)> {
        let mut slots = std::collections::BTreeMap::<&str, u32>::new();
        for (name, slot) in self.held_asks().flat_map(|a| &a.slots) {
            let count = slots.entry(name).or_default();
            *count = count.saturating_add(slot.count);
        }
        crate::lease_env::bindings(self.run(), threads, self.runner_memory(), slots)
    }
}

fn verify_capture_scope(record: LaunchRecord, lease: &model::Lease) -> fastgate_diag::Result<()> {
    let Some(dir) = &record.slice_dir else {
        return Ok(()); // The capture performs the no-swap check for a fallback lease.
    };
    let verify = || -> Result<(), String> {
        if !crate::machine::cgroup::own()
            .map_err(|d| d.cause)?
            .starts_with(dir)
        {
            return Err("the capture is outside its enclosing lease's slice".into());
        }
        let _pinned = record.slice_ownership.pin(dir)?;
        record.verify_limit(lease)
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
    let Some(run) = std::env::var(fastgate_base::env::LEASE_ENV)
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
    let in_slice = match crate::store::LaunchPhase::read(&launch).unit() {
        Some(unit @ Handle::Slice { .. }) => member_of(unit)?,
        // A unit its launcher holds for life, a session or a Job, tells its own members.
        Some(unit) if unit.holder().is_some() => member_of(unit)?,
        _ => false,
    };
    let in_group = crate::machine::units::group::members::within(launch.group).map_err(|why| {
        fastgate_diag::Diagnostic::error(&fastgate_diag::codes::queue::UNREADABLE_ENTRY, why)
    })?;
    if !in_slice && !in_group {
        let pgid = crate::machine::procs::own_group();
        if launch.group.is_some_and(|(group, _)| Some(group) == pgid) {
            return Err(Box::new(fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::queue::UNREADABLE_ENTRY,
                format!(
                    "run {run} still holds this process group, but its launcher ancestry cannot be verified"
                ),
            )));
        }
        return Ok(None);
    }
    let Some(mut record) = store.read_lease(&path)? else {
        return Ok(None);
    };
    let granted_threads = record.grant.threads;
    let runner_memory = launch.runner_memory(&record)?;
    let remaining = launch.remaining_threads;
    // The queue counts more threads for the run as soon as it was promised their memory. Until the
    // run has that memory a command inside it starts on no more than the memory there is pays for.
    let funded = record.recorded_limit(runner_memory);
    launch.apply_width(&mut record)?;
    record.grant.threads = record.grant.threads.min(funded);
    let external_memory = launch.external_memory.map_or(0, std::num::NonZeroU64::get);
    if launch.external_memory.is_some() {
        verify_capture_scope(launch, &record)?;
    }
    Ok(Some(Lease {
        store: store.clone(),
        launcher: queue.launcher.clone(),
        slice: None,
        granted_threads,
        unsplit: None,
        not_ended: Vec::new(),
        runner_memory: runner_memory.into(),
        external_memory,
        raises: Default::default(),
        raising: Default::default(),
        record,
        file: None,
        claim_files: Vec::new(),
        covered_claims: Vec::new(),
        claimed_disks: Vec::new(),
        waited: Duration::ZERO,
        own_command: false,
        watch: None,
        low: queue.low,
        remaining,
    }))
}

/// Whether this process runs in `unit`, as the backend that names it tells. A placement that
/// cannot be read is an error, never a no.
pub(crate) fn member_of(unit: &Handle) -> fastgate_diag::Result<bool> {
    let unread = |why: String| {
        fastgate_diag::Diagnostic::error(&fastgate_diag::codes::queue::MACHINE_UNREADABLE, why)
    };
    let me = Identity::this().map_err(|e| unread(format!("this process cannot be named: {e}")))?;
    match Backend::naming(unit).map_err(unread)?.membership(unit, &me) {
        Membership::Member => Ok(true),
        Membership::NotMember => Ok(false),
        Membership::Unknown(why) => Err(unread(why).into()),
    }
}

/// Reads whether a run's cancel mark is placed, as its launcher reads it.
#[derive(Debug, Clone)]
pub struct CancelProbe {
    store: crate::Store,
    registration: model::Registration,
}

impl CancelProbe {
    /// Whether the run was cancelled, or why the mark could not be read.
    pub fn placed(&self) -> fastgate_diag::Result<bool> {
        self.store.cancelled(&self.registration)
    }
}
