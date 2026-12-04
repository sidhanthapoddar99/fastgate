//! Reading tickets and leases: which are alive, which are dead, and what each holds.
//!
//! A ticket is alive while its waiter holds its lock. A lease is alive while any process holds its
//! lock or its run's slice holds a process: the kernel keeps a slice populated for the whole
//! process tree, whatever descriptors its programs close, and the lock covers a run with no slice.
//! A lease with a verified slice also keeps its grant until the slice is gone.

use super::marks::Holds;
use super::open::{Opened, locked, open, read};
use super::{Presence, Store, io};
use crate::model::{FORMAT, Lease, RunId, Ticket, now_ms};
use crate::schedule::Live;
use fastgate_diag::{Diagnostic, codes::queue as code};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
#[derive(Debug, Default)]
pub struct Scan {
    pub leases: Vec<Live>,
    /// Waiting runs that checked the queue within [`STALL_MS`].
    pub tickets: Vec<Ticket>,
    /// Waiting runs that did not.
    pub stalled: Vec<Ticket>,
    pub damaged: Vec<Damaged>,
    pub holds: Holds,
    pub cancels: BTreeSet<RunId>,
    /// Entries whose holders have exited, to set aside.
    pub dead: Vec<PathBuf>,
    /// Verified empty slices that still need to be collected.
    pub(crate) retiring: Vec<PathBuf>,
    pub(crate) child_rooms:
        std::collections::BTreeMap<crate::model::Registration, std::result::Result<u64, String>>,
    pub(crate) returned: BTreeSet<crate::model::Registration>,
    pub(crate) closed_handoffs: BTreeSet<crate::model::Registration>,
}

impl Scan {
    /// A returned child still owns a gated launcher, but its parent's active lease pays
    /// for that tree. If the parent disappears the orphan remains charged to the machine.
    pub(crate) fn is_returned(&self, live: &Live) -> bool {
        self.returned.contains(&live.lease.ticket.registration())
            && !crate::schedule::machine_charge(&live.lease.ticket, &self.leases)
    }

    pub(crate) fn charged_leases(&self) -> impl Iterator<Item = &Live> {
        self.leases.iter().filter(|entry| !self.is_returned(entry))
    }

    pub(crate) fn returned_tickets(&self) -> impl Iterator<Item = Ticket> + '_ {
        let tick = crate::model::boot_ms();
        self.leases.iter().filter_map(move |live| {
            let ticket = &live.lease.ticket;
            if !self.is_returned(live)
                || self.cancels.contains(&ticket.run)
                || self.closed_handoffs.contains(&ticket.registration())
                || ticket.deadline_tick.is_some_and(|end| tick >= end)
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
            Liveness::Dead => self.unlocked(path),
            other => other,
        }
    }

    /// The liveness of a lease no one holds the lock of: what its run's processes show.
    fn unlocked(&self, path: &Path) -> Liveness {
        let presence = self.presence_of(path);
        if matches!(presence, Presence::Absent | Presence::Unknown(_)) {
            match self.grant_needs_sync(path) {
                Ok(true) => return Liveness::Retiring,
                Ok(false) => {}
                Err(error) => return Liveness::Unknown(error.cause),
            }
        }
        match presence {
            Presence::Present => Liveness::Alive,
            Presence::Retiring => Liveness::Retiring,
            Presence::Absent => Liveness::Dead,
            Presence::Unknown(why) => Liveness::Unknown(why),
        }
    }

    /// The lease at `path`, read through one descriptor, or `None` when it is gone.
    pub(crate) fn read_lease(&self, path: &Path) -> fastgate_diag::Result<Option<Lease>> {
        read_named(path)
    }

    pub(crate) fn read_ticket(&self, run: &RunId) -> fastgate_diag::Result<Option<Ticket>> {
        read_named(&self.ticket_path(run))
    }

    // Old v4 writers could keep a separate charge after the producer's lease retired.
    fn check_old_funding(&self) -> fastgate_diag::Result<()> {
        #[derive(serde::Deserialize)]
        struct Funding {
            boot: String,
            phase: State,
        }
        #[derive(serde::Deserialize)]
        struct State {
            phase: String,
        }

        for path in list_where(self.root(), |path| {
            is_json(path)
                && path
                    .file_name()
                    .is_some_and(|name| name.as_encoded_bytes().starts_with(b"output-"))
        })? {
            let Some(bytes) = super::open::read_small(&path)? else {
                continue;
            };
            let record: Funding =
                serde_json::from_slice(&bytes).map_err(|error| io(&path, "read", &error.into()))?;
            if record.boot == super::boot_id()?
                && !matches!(record.phase.phase.as_str(), "declared" | "released")
            {
                return Err(Diagnostic::error(
                    &code::UNREADABLE_ENTRY,
                    format!(
                        "{} still holds a shared output charge from an older fastgate",
                        path.display()
                    ),
                )
                .into());
            }
        }
        Ok(())
    }

    /// Reads every ticket, lease, hold and cancel.
    pub fn scan(&self) -> fastgate_diag::Result<Scan> {
        self.check_pinned()?;
        self.check_old_funding()?;
        let now = now_ms();
        let mut scan = Scan::default();
        for (_, lease, _) in self.entries::<Lease>("leases", &mut scan)? {
            let (slice, compiler_threads) = match self.launch_record(lease.run()) {
                Ok(Some(record)) if record.registered.is_none_or(|seq| seq == lease.ticket.seq) => {
                    if record.compiler_cpu.is_base()
                        && record.reservation == Some(super::reservation::Reservation::Returned)
                    {
                        let registration = lease.ticket.registration();
                        if self.cancelled(&registration).unwrap_or(true) {
                            scan.closed_handoffs.insert(registration.clone());
                        }
                        scan.returned.insert(registration);
                    }
                    let extra = record.compiler_cpu.threads();
                    if !record.compiler_cpu.is_base()
                        && (!(1..=3).contains(&extra)
                            || record.registered != Some(lease.ticket.seq)
                            || lease.grant.threads.saturating_add(extra) > 4
                            || lease.ticket.allocation_parent().is_none()
                            || !lease
                                .ticket
                                .needs
                                .iter()
                                .any(|need| need == crate::model::COMPILER_CPU))
                    {
                        scan.damaged.push(damaged(
                            &self.lease_path(lease.run()),
                            true,
                            "compiler loan lacks its fenced child lease",
                        ));
                    }
                    (record.slice_dir, extra)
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
                    (None, 0)
                }
            };
            // A claim follows the slice of the run it is part of, whose use that run counts.
            let own = slice.as_deref().filter(|_| !lease.ticket.ask.claims_only());
            let used = own.and_then(crate::machine::usage);
            scan.leases.push(Live {
                age_ms: now.saturating_sub(lease.grant.at_ms),
                memory_now: used.as_ref().map(|u| u.memory),
                compiler_threads,
                cpu_usec: used.and_then(|u| u.cpu_usec),
                cpu_threads: None,
                slice: own.map(Path::to_path_buf),
                lease,
            });
        }
        let tick = crate::model::boot_ms();
        for (_, ticket, touched) in self.entries::<Ticket>("tickets", &mut scan)? {
            // The owner can still hold its descriptor. An expired ticket has no claim on a
            // future grant. Do not reclaim the file until its owner releases it.
            if ticket.deadline_tick.is_some_and(|end| tick >= end) || !self.open_job_ticket(&ticket)
            {
                continue;
            }
            let clock = if ticket.registered_tick.is_some() {
                SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(tick)
            } else {
                SystemTime::now()
            };
            let age = clock
                .duration_since(touched)
                .map_or(0, |d| d.as_millis() as u64);
            if age > STALL_MS {
                scan.stalled.push(ticket);
            } else {
                scan.tickets.push(ticket);
            }
        }
        scan.holds = self.holds()?;
        scan.cancels = self.cancels()?;
        Ok(scan)
    }

    /// Find the current grants' exact slice pins. The recorder reuses them between discoveries.
    pub(crate) fn pressure_grant_pins(
        &self,
    ) -> fastgate_diag::Result<(Vec<crate::pressure::GrantProbe>, bool)> {
        const MAX_GRANTS: usize = 128;
        self.check_pinned()?;
        let mut scan = Scan::default();
        let leases = self.entries::<Lease>("leases", &mut scan)?;
        let complete = scan.damaged.is_empty() && leases.len() <= MAX_GRANTS;
        let mut grants: Vec<_> = leases
            .into_iter()
            .filter(|(_, lease, _)| !lease.ticket.ask.claims_only())
            .take(MAX_GRANTS)
            .map(|(_, lease, _)| crate::pressure::GrantProbe {
                registration: lease.ticket.registration(),
                parent: lease.ticket.earlier_allocation_parent().cloned(),
                pin: self.pressure_grant_pin(&lease),
            })
            .collect();
        grants.sort_by_key(|grant| grant.registration.seq);
        self.check_pinned()?;
        Ok((grants, complete))
    }

    fn pressure_grant_pin(&self, lease: &Lease) -> Option<rustix::fd::OwnedFd> {
        let launch = self.registered_launch(&lease.ticket.registration()).ok()?;
        let dir = launch.slice_dir.as_deref()?;
        let pin = launch.slice_ownership.pin(dir).ok()?;
        let same = self.registered_launch(&lease.ticket.registration()).ok()? == launch;
        same.then_some(pin)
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
            let alive = match locked(&opened, &path) {
                Ok(true) => Liveness::Alive,
                Ok(false) if leases && !is_new(&path) => self.unlocked(&path),
                Ok(false) => Liveness::Dead,
                Err(d) => Liveness::Unknown(d.cause.clone()),
            };
            if alive == Liveness::Retiring {
                scan.retiring.push(path.clone());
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
    let known = crate::model::KNOWN_NEEDS;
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
    crate::bounded_io::with_deadline(move || list_now(&path, include))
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
mod tests {
    use super::*;
    use crate::model::{Ask, Cap, Class, Grant, Priority, Who};
    use crate::store::LaunchRecord;

    fn lease(run: &str, threads: u32, memory: u64) -> Lease {
        Lease {
            ticket: Ticket {
                format: FORMAT,
                run: RunId::new(run).expect("id"),
                who: Who {
                    project: "p".into(),
                    worktree: PathBuf::from("/w"),
                    target: "t".into(),
                    class: Class::Edit,
                    priority: Priority::Normal,
                    pid: 1,
                    pid_start: 1,
                    boot_id: None,
                },
                ask: Ask {
                    threads_min: threads,
                    threads_max: threads,
                    memory,
                    temp: None,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
                cap: Cap::default(),
                checkout_cap: Cap::default(),
                bounds: Vec::new(),
                disk: None,
                asked_at_ms: 0,
                seq: 0,
                ledger_root: None,
                registered_tick: None,
                deadline_tick: None,
                expected_ms: None,
                memory_estimate: None,
                policy: None,
                parent: None,
                needs: Vec::new(),
            },
            grant: Grant {
                threads,
                memory,
                at_ms: 0,
                order: None,
            },
            kept: None,
        }
    }

    fn incomplete_submission(store: &Store, bytes: usize) -> (RunId, PathBuf) {
        let lease = lease("unattached-slice", 1, 256 << 20);
        let run = lease.run().clone();
        let ack = format!("{run}+fixture.ack");
        let mut record = LaunchRecord::for_ticket(&lease.ticket);
        record.stage = crate::store::Stage::Launching;
        record.ack = Some(ack.clone());
        record.boot_id = Some(crate::store::boot_id().unwrap().to_owned());
        let unique = RunId::generate().as_str().replace('-', "_");
        let suffix = format!("-fastgate_{unique}.slice");
        let unit = format!("{}{suffix}", "a".repeat(bytes - suffix.len()));
        let dir = crate::machine::cgroup_dir(&format!("user-fixture.slice/{unit}"));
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
    fn same_boot_legacy_output_funding_blocks_new_grants() {
        let root = tempfile::tempdir().expect("private store");
        let store = Store::at(root.path()).expect("queue");
        let path = store.root().join("output-legacy-run.json");
        let boot = crate::store::boot_id().expect("boot");
        let publish = |phase| {
            std::fs::write(
                &path,
                serde_json::json!({
                    "boot": boot,
                    "phase": { "phase": phase },
                })
                .to_string(),
            )
            .expect("legacy record")
        };

        publish("declared");
        store.scan().expect("nothing has been funded");
        publish("published");
        let error = store.scan().expect_err("old charge still holds");
        assert_eq!(error.code.id, code::UNREADABLE_ENTRY.id);
        publish("released");
        store.scan().expect("the old charge is gone");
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

        let limits = crate::Limits::from_config(&Default::default()).unwrap();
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
        let _cleaner = fastgate_store::flock::FileLock::exclusive(file).unwrap();
        let limits = crate::Limits::from_config(&Default::default()).unwrap();
        let queue = crate::Queue::new(store.clone(), limits);

        let fault = queue
            .cancel(&run)
            .expect_err("cleanup cannot prove retirement");
        assert_eq!(fault.code.id, code::SIGNAL_FAILED.id);
        assert!(fault.cause.contains("its lease remains charged"));
        assert!(store.is_cancelled(&run));
        assert!(claim.exists());
        assert_eq!(
            store.lease_liveness(&store.lease_path(&run)),
            Liveness::Retiring
        );
    }

    #[test]
    fn a_missing_slice_with_a_valid_length_keeps_its_submission_charged() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let (run, claim) = incomplete_submission(&store, 255);
        store.cleanup();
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
