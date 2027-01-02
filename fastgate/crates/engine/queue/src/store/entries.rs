//! Reading tickets and leases: which are alive, which are dead, and what each holds.
//!
//! A ticket is alive while its waiter holds its lock. A lease is alive while any process holds its
//! lock or its run's slice holds a process: the kernel keeps a slice populated for the whole
//! process tree, whatever descriptors its programs close, and the lock covers a run with no slice.
//! A lease with a verified slice also keeps its grant until the slice is gone.

use super::open::{Opened, locked, open, read};
use super::{Presence, Store, io};
use fastgate_base::RunId;
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::model::{FORMAT, Lease, Ticket};
use fastgate_schedule::schedule::Live;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Poll interval while waiting for retiring entries to clear.
const RETIRE_POLL: Duration = Duration::from_millis(50);

/// A waiting run touches its ticket at every check. One untouched this long is stopped or stuck:
/// it keeps its place, but the plan keeps no room for it until it checks again.
pub const STALL_MS: u64 = 5_000;

/// Whether an entry is alive. Only `Dead` lets an entry go: an observation that fails is
/// `Unknown`, which keeps the entry and the room it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Liveness {
    Alive,
    /// The starter has unlocked, and creation or removal of its slice remains unproved.
    Retiring,
    Dead,
    /// The file is gone.
    Gone,
    Unknown(String),
}

/// Whether a lease occupies its room, from its lock and, only when the lock is free, what its run's
/// processes show. Only `Dead` frees the room. The one table every reader of a lease's liveness
/// goes through:
///
/// | Lock | Presence | Liveness |
/// |---|---|---|
/// | held | not read | alive |
/// | free | present | alive |
/// | free | retiring | retiring: it keeps its room, and its retirement is scheduled |
/// | free | unknown | unknown: it keeps its room |
/// | free | absent | dead: it is set aside |
///
/// A lock whose holder just died still counts as held until the system releases it.
pub(crate) fn occupies(held: bool, presence: impl FnOnce() -> Presence) -> Liveness {
    if held {
        return Liveness::Alive;
    }
    match presence() {
        Presence::Present => Liveness::Alive,
        Presence::Retiring => Liveness::Retiring,
        Presence::Absent => Liveness::Dead,
        Presence::Unknown(why) => Liveness::Unknown(why),
    }
}

/// Whether the file at `path` is locked by a live holder.
pub fn liveness(path: &Path) -> Liveness {
    match open(path) {
        Ok(None) => Liveness::Gone,
        Ok(Some(o)) => match locked(&o, path) {
            Ok(true) => Liveness::Alive,
            Ok(false) => Liveness::Dead,
            Err(d) => Liveness::Unknown(d.cause.clone()),
        },
        Err(d) => Liveness::Unknown(d.cause.clone()),
    }
}

/// A live entry that cannot be read. The room it holds is unknown, so nothing is admitted while
/// a lease is damaged; a damaged ticket holds no room and is only listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Damaged {
    /// The entry's file name without `.json`.
    pub run: String,
    pub lease: bool,
    pub why: String,
    #[serde(skip)]
    unknown_need: bool,
}

impl Damaged {
    /// An unreadable lease hides capacity. A ticket whose feature is unknown hides how
    /// it participates in the plan.
    pub(crate) fn blocks_plan(&self) -> bool {
        self.lease || self.unknown_need
    }
}

/// Everything in the queue now.
#[derive(Debug, Clone, Default)]
pub struct Scan {
    pub(crate) current: Option<fastgate_schedule::model::Kept>,
    pub leases: Vec<Live>,
    /// Detached containers with a readable charge, each under one kept service.
    pub(crate) service_groups: std::collections::BTreeMap<PathBuf, RunId>,
    /// Waiting runs that checked the queue within [`STALL_MS`].
    pub tickets: Vec<Ticket>,
    /// Waiting runs that did not.
    pub stalled: Vec<Ticket>,
    pub damaged: Vec<Damaged>,
    pub cancels: BTreeSet<RunId>,
    /// Entries whose holders have exited, to set aside.
    pub dead: Vec<PathBuf>,
    /// Verified empty slices that still need to be collected.
    pub(crate) retiring: Vec<PathBuf>,
    /// Leases whose lock is free while their unit still holds processes.
    pub(crate) unattended: Vec<PathBuf>,
    pub(crate) child_rooms: std::collections::BTreeMap<
        fastgate_schedule::model::Registration,
        std::result::Result<u64, String>,
    >,
    pub(crate) returned: BTreeSet<fastgate_schedule::model::Registration>,
    pub(crate) closed_handoffs: BTreeSet<fastgate_schedule::model::Registration>,
}

impl Scan {
    /// How many runs hold or wait for a share of the machine. An entry whose state cannot be read
    /// counts, because it may be a run. A kept service does not: no process of a run belongs to
    /// it, and `fastgate queue` lists none.
    pub fn runs(&self) -> usize {
        let leases = self.leases.iter().filter(|l| !l.lease.kept_service());
        leases.count() + self.tickets.len() + self.stalled.len() + self.damaged.len()
    }

    /// How many services are kept for later runs. The queue holds the only record of each. One whose
    /// home is gone does not count, because its commands went with the home.
    pub fn kept_services(&self) -> usize {
        let kept = self.leases.iter().filter(|l| l.lease.kept_service());
        let gone = |home: &String| !Path::new(home).is_dir();
        kept.filter(|l| !l.lease.ticket.who.home.as_ref().is_some_and(gone))
            .count()
    }

    /// Whether every live entry that blocks `update` or `uninstall` is retiring.
    pub(crate) fn only_retiring(&self) -> bool {
        if self.retiring.is_empty()
            || !self.tickets.is_empty()
            || !self.stalled.is_empty()
            || !self.damaged.is_empty()
        {
            return false;
        }
        let retiring: BTreeSet<_> = self
            .retiring
            .iter()
            .filter_map(|path| super::run_of(path))
            .collect();
        let mut active = false;
        for live in &self.leases {
            if live.lease.kept_service() {
                continue;
            }
            if !retiring.contains(live.lease.run()) {
                return false;
            }
            active = true;
        }
        active
    }

    pub(crate) fn registered(&self, id: &fastgate_schedule::model::Registration) -> Option<&Live> {
        self.leases
            .iter()
            .find(|live| live.lease.ticket.registration() == *id)
    }

    /// A returned child still owns a gated launcher, but its parent's active lease pays
    /// for that tree. If the parent disappears the orphan remains charged to the machine.
    pub(crate) fn is_returned(&self, live: &Live) -> bool {
        self.returned.contains(&live.lease.ticket.registration())
            && !fastgate_schedule::schedule::machine_charge(&live.lease.ticket, &self.leases)
    }

    pub(crate) fn charged_leases(&self) -> impl Iterator<Item = &Live> {
        self.leases.iter().filter(|entry| !self.is_returned(entry))
    }

    pub(crate) fn returned_tickets(&self) -> impl Iterator<Item = Ticket> + '_ {
        self.leases.iter().filter_map(move |live| {
            let ticket = &live.lease.ticket;
            if !self.is_returned(live)
                || self.cancels.contains(&ticket.run)
                || self.closed_handoffs.contains(&ticket.registration())
            {
                return None;
            }
            let mut ticket = ticket.clone();
            // A parked launcher already has its environment and cgroup configured for
            // this exact offer. Reissue that amount, or keep it at the exec gate.
            ticket.ask.threads_min = live.lease.grant.threads;
            ticket.ask.threads_max = live.lease.grant.threads;
            ticket.ask.memory = live.lease.grant.memory;
            Some(ticket)
        })
    }

    pub(crate) fn require_complete(&self) -> fastgate_diag::Result<()> {
        if let Some(damaged) = self.damaged.iter().find(|entry| entry.blocks_plan()) {
            return Err(Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                format!("run {} cannot be read: {}", damaged.run, damaged.why),
            )));
        }
        Ok(())
    }
}

impl Store {
    /// Whether the lease at `path` is alive: its lock is held, or its run's slice holds a process.
    pub fn lease_liveness(&self, path: &Path) -> Liveness {
        match liveness(path) {
            Liveness::Alive => occupies(true, || self.presence_of(path)),
            Liveness::Dead => occupies(false, || self.presence_of(path)),
            other => other,
        }
    }

    /// The lease at `path`, read through one descriptor, or `None` when it is gone.
    pub(crate) fn read_lease(&self, path: &Path) -> fastgate_diag::Result<Option<Lease>> {
        read_named(path)
    }

    /// Reads every ticket, lease and cancel.
    pub fn scan(&self) -> fastgate_diag::Result<Scan> {
        let mut scan = self.scan_leases()?;
        let tick =
            SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(crate::clock::boot_ms());
        for (_, ticket, touched) in self.entries::<Ticket>("tickets", &mut scan)? {
            let age = tick
                .duration_since(touched)
                .map_or(0, fastgate_base::time::millis);
            if age > STALL_MS {
                scan.stalled.push(ticket);
            } else {
                scan.tickets.push(ticket);
            }
        }
        scan.cancels = self.cancels()?;
        Ok(scan)
    }

    /// Like [`Self::scan`], waiting up to the retirement grace when only retiring entries remain.
    pub fn scan_settled(&self) -> fastgate_diag::Result<Scan> {
        settle_retiring(
            fastgate_exec::isolation::job::presence::GRACE,
            RETIRE_POLL,
            || self.scan(),
        )
    }

    /// Reads every lease, and neither the tickets nor the cancels, for a decision about running
    /// work only.
    pub(crate) fn scan_leases(&self) -> fastgate_diag::Result<Scan> {
        self.read_leases(true)
    }

    /// Handle lookups need liveness and registration checks, without sampling
    /// every running process and container under the admission lock.
    pub(super) fn service_owners(&self) -> fastgate_diag::Result<Scan> {
        self.read_leases(false)
    }

    fn read_leases(&self, measure: bool) -> fastgate_diag::Result<Scan> {
        self.check_pinned()?;
        let now = now_ms();
        let mut scan = Scan::default();
        let mut children = std::collections::BTreeMap::new();
        for (_, mut lease, _) in self.entries::<Lease>("leases", &mut scan)? {
            if let Some(parent) = lease.ticket.allocation_parent() {
                let total = children.entry(parent.clone()).or_insert(0u32);
                *total = total.saturating_add(lease.grant.threads);
            }
            let (mut remaining_threads, mut promised, mut grown_ms) = (None, None, None);
            let mut narrowed_at_ms = None;
            let slice = match self.launch_record(lease.run()) {
                Ok(Some(record)) if record.registered.is_none_or(|seq| seq == lease.ticket.seq) => {
                    if record.reservation == Some(super::reservation::Reservation::Returned) {
                        let registration = lease.ticket.registration();
                        if self.cancelled(&registration).unwrap_or(true) {
                            scan.closed_handoffs.insert(registration.clone());
                        }
                        scan.returned.insert(registration);
                    }
                    if record.registered == Some(lease.ticket.seq) {
                        match record.apply_width(&mut lease) {
                            Ok(()) if !measure => {}
                            Ok(()) => {
                                super::meter::account(self, &mut lease, &record, &mut scan);
                                remaining_threads = record.remaining_threads;
                                promised = record.promised_memory;
                                if let Some(bytes) = self.service_remainder(&lease, &record) {
                                    lease.grant.memory = bytes;
                                    promised = None;
                                    remaining_threads = Some(1);
                                }
                                grown_ms = (record.expanded_threads.is_some() || record.gave_way)
                                    .then(|| self.width_age_ms(lease.run(), &record));
                                narrowed_at_ms = record.widths.narrowed_at();
                            }
                            Err(d) => scan.damaged.push(damaged(
                                &self.lease_path(lease.run()),
                                true,
                                &d.cause,
                            )),
                        }
                    }
                    record.slice_dir
                }
                result => {
                    let why = match result {
                        Ok(Some(_)) => {
                            "the launch record belongs to another registration".to_owned()
                        }
                        Ok(None) => "the launch record is missing".to_owned(),
                        Err(d) => d.cause,
                    };
                    scan.damaged
                        .push(damaged(&self.lease_path(lease.run()), true, &why));
                    None
                }
            };
            // The folder of its builds is free for the next run.
            let builds = lease.ticket.builds.take();
            lease.ticket.builds = builds.filter(|builds| !builds.has_ended());
            // A claim follows the slice of the run it is part of, whose use that run counts.
            let own = slice
                .as_deref()
                .filter(|_| measure && !lease.ticket.ask.claims_only());
            let used = own.and_then(crate::machine::usage);
            scan.leases.push(Live {
                age_ms: now.saturating_sub(lease.grant.at_ms),
                grown_ms,
                narrowed_at_ms,
                memory_now: used.map(|u| u.memory),
                held: 0,
                in_limits: 0,
                promised,
                cpu_threads: None,
                cpu_us: used.and_then(|u| u.cpu_usec),
                remaining_threads,
                slice: own.map(Path::to_path_buf),
                lease,
            });
        }
        // A previously admitted nested job may still own more than the new charge.
        // New allocations already plan against the smaller amount.
        if !children.is_empty() {
            for live in &mut scan.leases {
                if let Some(remaining) = live.remaining_threads
                    && let Some(&held) = children.get(&live.lease.ticket.registration())
                {
                    live.remaining_threads = Some(remaining.max(held));
                }
            }
        }
        Ok(scan)
    }

    /// How long `run` has had the width in its launch `record`. A record of an older version does not
    /// say it, so there it is the time since the file was written, which is that long at most. A time
    /// that cannot be read is now, so its threads count as in use.
    fn width_age_ms(&self, run: &RunId, record: &super::LaunchRecord) -> u64 {
        if let Some(since) = record.width_since_ms {
            return crate::clock::boot_ms().saturating_sub(since);
        }
        let written = std::fs::metadata(self.launch_path(run)).and_then(|file| file.modified());
        let since = written.ok().and_then(|at| at.elapsed().ok());
        since.map_or(0, |ago| u64::try_from(ago.as_millis()).unwrap_or(u64::MAX))
    }

    /// The live entries in `dir`, read, with when each was last touched. Dead ones go into
    /// `scan.dead`. Live ones that cannot be read, and any whose liveness cannot be told, go into
    /// `scan.damaged`: an entry is set aside only when it is known to be dead.
    fn entries<T: DeserializeOwned + Format + Named>(
        &self,
        dir: &str,
        scan: &mut Scan,
    ) -> fastgate_diag::Result<Vec<(PathBuf, T, SystemTime)>> {
        let leases = dir == "leases";
        let mut out = Vec::new();
        for path in list(&self.dir(dir))? {
            let opened = match open(&path) {
                Ok(Some(opened)) => opened,
                Ok(None) => continue,
                Err(d) if is_new(&path) => {
                    scan.damaged.push(damaged(&path, false, &d.cause));
                    continue;
                }
                Err(d) => {
                    scan.damaged.push(damaged(&path, leases, &d.cause));
                    continue;
                }
            };
            let lock = locked(&opened, &path);
            let alive = match &lock {
                // A ticket, or a lease still being written, has no run whose processes could
                // hold it once its lock is free.
                Ok(held) if leases && !is_new(&path) => occupies(*held, || self.presence_of(&path)),
                Ok(held) => occupies(*held, || Presence::Absent),
                Err(d) => Liveness::Unknown(d.cause.clone()),
            };
            if alive == Liveness::Retiring {
                scan.retiring.push(path.clone());
            }
            if leases && alive == Liveness::Alive && matches!(lock, Ok(false)) {
                scan.unattended.push(path.clone());
            }
            match alive {
                Liveness::Dead => scan.dead.push(path),
                Liveness::Unknown(ref why) => scan.damaged.push(damaged(&path, leases, why)),
                _ if is_new(&path) => {}
                _ => match read_entry::<T>(&opened, &path) {
                    Ok(record) => out.push((path, record, opened.modified)),
                    Err(e) => {
                        let unknown_need = matches!(e, EntryError::Need(_));
                        let mut fault = damaged(&path, leases, &e.diagnostic().cause);
                        fault.unknown_need = unknown_need;
                        scan.damaged.push(fault);
                    }
                },
            }
        }
        Ok(out)
    }
}

/// Waits up to `grace` when only retiring entries remain in the queue, returning immediately as
/// soon as nothing is retiring or anything else is live or unreadable.
pub(crate) fn settle_retiring(
    grace: Duration,
    poll: Duration,
    mut scan: impl FnMut() -> fastgate_diag::Result<Scan>,
) -> fastgate_diag::Result<Scan> {
    let mut current = scan()?;
    if !current.only_retiring() {
        return Ok(current);
    }
    // Count the grace from after the first scan so a job whose retirement clock started during
    // that scan has reached its full grace by the final scan.
    let deadline = Instant::now() + grace;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(current);
        }
        std::thread::sleep(poll.min(left));
        current = scan()?;
        if !current.only_retiring() {
            return Ok(current);
        }
    }
}

fn damaged(path: &Path, lease: bool, why: &str) -> Damaged {
    let run = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Damaged {
        run,
        lease,
        why: why.to_owned(),
        unknown_need: false,
    }
}

/// The format a record states, and the features it needs its readers to know.
pub(crate) trait Format {
    fn format(&self) -> u32;
    fn needs(&self) -> &[String];
}

impl Format for Ticket {
    fn format(&self) -> u32 {
        self.format
    }

    fn needs(&self) -> &[String] {
        &self.needs
    }
}

impl Format for Lease {
    fn format(&self) -> u32 {
        self.ticket.format
    }

    fn needs(&self) -> &[String] {
        &self.ticket.needs
    }
}

/// The run a record names, which must be its file's name.
pub(crate) trait Named {
    fn run(&self) -> &RunId;
}

impl Named for Ticket {
    fn run(&self) -> &RunId {
        &self.run
    }
}

impl Named for Lease {
    fn run(&self) -> &RunId {
        &self.ticket.run
    }
}

enum EntryError {
    Invalid(Box<Diagnostic>),
    Need(Box<Diagnostic>),
}

impl EntryError {
    fn diagnostic(self) -> Box<Diagnostic> {
        match self {
            Self::Invalid(d) | Self::Need(d) => d,
        }
    }
}

fn read_named<T: DeserializeOwned + Format + Named>(
    path: &Path,
) -> fastgate_diag::Result<Option<T>> {
    open(path)?
        .map(|opened| read_entry(&opened, path).map_err(EntryError::diagnostic))
        .transpose()
}

/// One live record, read through the descriptor its liveness was probed on. A record in another
/// format, one that does not parse, or one that names another run than its file is FG8003.
fn read_entry<T: DeserializeOwned + Format + Named>(
    opened: &Opened,
    path: &Path,
) -> Result<T, EntryError> {
    let text = read(opened, path).map_err(EntryError::Invalid)?;
    let unreadable = |why: String| {
        Box::new(Diagnostic::error(
            &code::UNREADABLE_ENTRY,
            format!("{} is alive but cannot be read: {why}", path.display()),
        ))
    };
    let record: T = serde_json::from_slice(&text)
        .map_err(|e| EntryError::Invalid(unreadable(e.to_string())))?;
    if record.format() != FORMAT {
        return Err(EntryError::Invalid(unreadable(format!(
            "it is in format {}, and this fastgate reads format {FORMAT}",
            record.format()
        ))));
    }
    let known = fastgate_schedule::model::KNOWN_NEEDS;
    if let Some(need) = record.needs().iter().find(|n| !known.contains(&n.as_str())) {
        return Err(EntryError::Need(unreadable(format!(
            "it needs `{need}`, which this fastgate does not know, so it cannot plan with it"
        ))));
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if record.run().as_str() != stem {
        return Err(EntryError::Invalid(unreadable(format!(
            "it names run {}",
            record.run()
        ))));
    }
    Ok(record)
}

/// Whether `path` is a record still being written, `.new-<run>`.
pub(crate) fn is_new(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.as_encoded_bytes().starts_with(b".new-"))
}

/// The JSON files in `dir`, and records still being written, sorted.
pub(crate) fn list(dir: &Path) -> fastgate_diag::Result<Vec<PathBuf>> {
    list_where(dir, |path| is_json(path) || is_new(path))
}

pub(super) fn list_where(
    dir: &Path,
    include: impl Fn(&Path) -> bool + Send + 'static,
) -> fastgate_diag::Result<Vec<PathBuf>> {
    let path = dir.to_path_buf();
    fastgate_base::bounded_io::with_deadline(move || list_now(&path, include))
        .map_err(|e| io(dir, "listed", &e))
}

fn list_now(dir: &Path, include: impl Fn(&Path) -> bool) -> std::io::Result<Vec<PathBuf>> {
    // A folder that is missing is an error, never an empty one: the queue makes every folder
    // when it first makes its format's folder, so a missing one was moved or removed, and its
    // live entries may still be held where it went.
    let entries = std::fs::read_dir(dir)?;
    let mut out = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if include(&path) {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

pub(crate) fn is_json(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| !n.as_encoded_bytes().starts_with(b"."))
        && path.extension().is_some_and(|e| e == "json")
}

pub(crate) fn remove(path: &Path) -> fastgate_diag::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(path, "removed", &e)),
    }
}

#[cfg(test)]
mod occupancy_tests;

#[cfg(all(test, target_os = "linux"))]
pub(super) mod tests {
    use super::*;
    use crate::store::LaunchRecord;
    use fastgate_schedule::model::Class;

    pub(crate) fn lease(run: &str, threads: u32, memory: u64) -> Lease {
        let mut ticket = Ticket::fixture(run, threads, memory);
        ticket.who.class = Class::Edit;
        Lease::fixture(ticket, threads)
    }

    fn incomplete_submission(store: &Store, bytes: usize) -> (RunId, PathBuf) {
        let lease = lease("unattached-slice", 1, 256 << 20);
        let run = lease.run().clone();
        let ack = format!("{run}+fixture.ack");
        let mut record = LaunchRecord::for_ticket(&lease.ticket);
        record.stage = crate::store::Stage::Launching;
        record.ack = Some(ack.clone());
        record.boot_id = Some(crate::store::boot_id().unwrap().to_owned());
        let own = fastgate_exec::isolation::unit_name::component('q', RunId::generate().as_str());
        let suffix = format!("-{own}.slice");
        let unit = format!("{}{suffix}", "a".repeat(bytes - suffix.len()));
        let dir =
            fastgate_exec::isolation::systemd::cgroup::dir(&format!("user-fixture.slice/{unit}"));
        let slice = crate::scope::Slice::from_dir(&dir).unwrap();
        let admission = store.admission().unwrap();
        let held = store
            .write_lease_with_launch(&admission, &lease, &record)
            .unwrap();
        store
            .claim_monitor(
                &admission,
                &lease.ticket.registration(),
                &ack,
                &slice,
                crate::scope::SliceOwnership::submitting(&ack),
            )
            .unwrap();
        admission.release().unwrap();
        assert_eq!(
            store.lease_liveness(&store.lease_path(&run)),
            Liveness::Alive
        );
        held.release().unwrap();
        (run, store.dir("cleanup").join(format!("{ack}.monitor")))
    }

    #[test]
    fn a_record_without_a_field_every_writer_sets_is_damaged_and_a_lease_then_holds_admission() {
        for field in ["seq", "registered_tick", "policy"] {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::at(&dir.path().join("queue")).unwrap();
            let admission = store.admission().unwrap();
            let cut = |folder: &str, value: serde_json::Value| {
                let mut value = value;
                value.as_object_mut().unwrap().remove(field).expect(field);
                std::fs::write(store.dir(folder).join("short.json"), value.to_string()).unwrap();
                store.scan().unwrap()
            };
            let ticket = Ticket::fixture("short", 1, 1);
            let held = store.write_ticket(&admission, &ticket).unwrap();
            let scan = cut("tickets", serde_json::to_value(&ticket).unwrap());
            assert!(scan.tickets.is_empty() && scan.damaged[0].why.contains(field));
            held.remove();
            let lease = Lease::fixture(ticket, 1);
            let _held = store.write_lease(&admission, &lease).unwrap();
            let scan = cut("leases", serde_json::to_value(&lease).unwrap());
            assert!(scan.require_complete().unwrap_err().cause.contains(field));
        }
    }

    #[test]
    fn an_overlong_slice_submission_reclaims_its_unattached_lease() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let (run, claim) = incomplete_submission(&store, 256);
        let lease = store.lease_path(&run);
        assert_eq!(store.lease_liveness(&lease), Liveness::Retiring);

        store.cleanup();

        assert_eq!(store.lease_liveness(&lease), Liveness::Dead);
        assert!(!claim.exists());
        let admission = store.admission().unwrap();
        let scan = store.scan().unwrap();
        assert_eq!(scan.dead, vec![lease.clone()]);
        store.reclaim(&admission, &scan.dead).unwrap();
        assert!(!lease.exists());
        assert!(store.dir("retired").join(format!("{run}.json")).exists());
    }

    #[test]
    fn cancellation_recovers_the_exact_unattached_lease_without_a_waiter() {
        let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        let dir = tempfile::tempdir_in(runtime).unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let (run, claim) = incomplete_submission(&store, 256);
        let lease = store.lease_path(&run);
        assert_eq!(store.lease_liveness(&lease), Liveness::Retiring);

        let limits = fastgate_schedule::Limits::test_defaults();
        let queue = crate::Queue::new(store.clone(), limits);
        let cancelled = queue.cancel(&run).unwrap();
        assert_eq!(cancelled.reached, crate::Reached::BeforeLaunch);
        assert!(!claim.exists());
        assert!(!lease.exists());
        assert!(store.dir("retired").join(format!("{run}.json")).exists());
    }

    #[test]
    fn cancellation_reports_the_retained_charge_when_cleanup_cannot_proceed() {
        let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        let dir = tempfile::tempdir_in(runtime).unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let (run, claim) = incomplete_submission(&store, 255);
        let file = std::fs::File::create(store.root().join("pruned")).unwrap();
        let _cleaner = fastgate_base::fs::flock::FileLock::exclusive(file).unwrap();
        let limits = fastgate_schedule::Limits::test_defaults();
        let queue = crate::Queue::new(store.clone(), limits);

        let fault = queue
            .cancel(&run)
            .expect_err("cleanup cannot prove retirement");
        assert_eq!(fault.code.id, code::SIGNAL_FAILED.id);
        assert!(fault.cause.contains("its lease remains charged"));
        assert!(store.cancels().unwrap().contains(&run));
        assert!(claim.exists());
        assert_eq!(
            store.lease_liveness(&store.lease_path(&run)),
            Liveness::Retiring
        );
    }

    #[test]
    fn a_claim_in_a_runs_slice_leaves_the_slices_use_to_the_run() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let slice = dir.path().join("app-fastgate_r.slice");
        std::fs::create_dir(&slice).expect("slice");
        std::fs::write(slice.join("memory.current"), "1073741824\n").expect("write");
        std::fs::write(slice.join("memory.stat"), "inactive_file 0\n").expect("write");
        let a = store.admission().expect("lock");
        let mut record = LaunchRecord::admitted();
        record.slice_dir = Some(slice.clone());
        let mut held = Vec::new();
        for l in [lease("run", 1, 1 << 30), lease("claim", 0, 0)] {
            held.push(store.write_lease(&a, &l).expect("lease"));
            store.write_launch(&a, l.run(), &record).expect("record");
        }
        let scan = store.scan().expect("scan");
        let live = |run: &str| {
            let found = scan.leases.iter().find(|l| l.lease.run().as_str() == run);
            found.expect("listed").clone()
        };
        assert_eq!(live("run").memory_now, Some(1 << 30));
        assert_eq!(live("run").slice, Some(slice));
        assert_eq!(
            live("claim").memory_now,
            None,
            "the run counts its slice once"
        );
        assert_eq!(live("claim").slice, None);
        assert_eq!(live("claim").charged(), 0);
    }
}
