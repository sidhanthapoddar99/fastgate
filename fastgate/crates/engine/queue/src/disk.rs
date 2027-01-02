//! Admission on the filesystems that receive this run's outputs.

pub mod stopped;

use crate::Store;
use fastgate_base::amount::DiskFloor;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::model::{DiskPolicy, Registration, Ticket};
use fastgate_schedule::reason::reason_text;
use fastgate_schedule::schedule::Reason;
#[cfg(unix)]
use rustix::fs;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::mem::{Discriminant, discriminant};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use stopped::{refusal, unusable};

/// The floor that counts for the one that the settings name.
pub(crate) fn floor(named: DiskFloor) -> DiskFloor {
    #[cfg(feature = "test-queue")]
    let named = crate::store::private_disk_floor(named);
    named
}

/// Whether the disk of `path` still keeps the floor `named` once `bytes` more are written there, or
/// `None` when the disk cannot be read. A folder in RAM takes nothing of a disk.
pub fn takes(path: &Path, named: DiskFloor, bytes: u64) -> Option<bool> {
    let space = Space::read(path, floor(named)).ok()?;
    Some(space.is_none_or(|space| space.available >= space.floor.saturating_add(bytes)))
}

/// The disk policy that keeps `floor` free on each of `paths`, made absolute against the current
/// folder; `None` when the floor is zero.
pub(crate) fn policy(
    floor: DiskFloor,
    paths: impl IntoIterator<Item = PathBuf>,
) -> io::Result<Option<DiskPolicy>> {
    if floor.of(100) == 0 {
        return Ok(None);
    }
    let paths = paths
        .into_iter()
        .map(std::path::absolute)
        .collect::<io::Result<_>>()?;
    Ok(Some(DiskPolicy::new(floor, paths)))
}

/// Why `policy`'s filesystems keep a run from starting now, from a fresh reading.
pub fn blocked(policy: &DiskPolicy) -> Option<Reason> {
    ProbeSet::observe(std::iter::once(policy)).blocked(policy)
}

/// Whether a filesystem `policy` names is below its floor, so freeing space may let the run start.
pub fn needs_reclamation(policy: &DiskPolicy) -> bool {
    blocked(policy).is_some_and(|reason| unusable(&reason).is_none())
}

pub(crate) fn reclaim(policy: &DiskPolicy, store: &Store, reader: &ProbeReader) {
    if reader
        .observe(std::iter::once(policy))
        .blocked(policy)
        .is_some_and(|reason| unusable(&reason).is_none())
    {
        // The RAM build cache is on tmpfs and cannot reclaim space on this disk.
        store.prune_for_space();
    }
}

type Reading = Result<Option<Space>, String>;

/// One bounded set of filesystem readings, collected outside account admission.
#[derive(Default)]
pub(crate) struct ProbeSet {
    paths: BTreeMap<PathBuf, Reading>,
}

impl ProbeSet {
    pub(crate) fn observe<'a>(policies: impl IntoIterator<Item = &'a DiskPolicy>) -> Self {
        ProbeReader::default().observe(policies)
    }

    pub(crate) fn for_launch<'a>(
        reader: &ProbeReader,
        own: impl IntoIterator<Item = &'a DiskPolicy>,
        peers: impl Iterator<Item = &'a DiskPolicy>,
    ) -> Self {
        static PEERS: OnceLock<ProbeReader> = OnceLock::new();
        let end = disk_deadline();
        let paths: BTreeSet<_> = own.into_iter().flat_map(|policy| policy.paths()).collect();
        let required = reader.submit_paths(paths.iter().copied(), end);
        let other = PEERS.get_or_init(ProbeReader::default).submit_paths(
            peers
                .flat_map(|peer| peer.paths())
                .filter(|path| !paths.contains(path)),
            end,
        );
        let mut paths: BTreeMap<_, _> = required
            .into_iter()
            .map(|(path, read)| (path, read.wait(end)))
            .collect();
        // Let ready peers compete in this turn. A stalled peer has no workers in common with the caller.
        let peer_end = end.min(Instant::now() + Duration::from_millis(20));
        paths.extend(
            other
                .into_iter()
                .map(|(path, read)| (path, read.wait(peer_end))),
        );
        Self { paths }
    }

    pub(crate) fn blocked(&self, policy: &DiskPolicy) -> Option<Reason> {
        self.blockages(std::iter::once(policy))
    }

    pub(crate) fn blockages<'a>(
        &self,
        policies: impl IntoIterator<Item = &'a DiskPolicy>,
    ) -> Option<Reason> {
        let found = policies.into_iter().flat_map(|policy| {
            let paths = policy.paths().iter();
            paths.filter_map(|path| self.path_blockage(path, policy.floor()))
        });
        let mut reasons = once_a_disk(found);
        match reasons.len() {
            0 => None,
            1 => reasons.pop(),
            _ => Some(Reason::DiskPaths { reasons }),
        }
    }

    pub(crate) fn check<'a>(
        &self,
        policies: impl IntoIterator<Item = &'a DiskPolicy>,
    ) -> fastgate_diag::Result<()> {
        self.blockages(policies)
            .map_or(Ok(()), |reason| Err(refusal(&reason).boxed()))
    }

    /// As [`ProbeSet::check`], for the launch of a run that was admitted: it waits for the space.
    pub(crate) fn launches<'a>(
        &self,
        policies: impl IntoIterator<Item = &'a DiskPolicy>,
    ) -> fastgate_diag::Result<()> {
        let waits = |reason| Diagnostic::error(&code::WOULD_WAIT, reason_text(&reason));
        self.blockages(policies).map_or(Ok(()), |reason| {
            Err(unusable(&reason).unwrap_or_else(|| waits(reason)).boxed())
        })
    }

    /// What holds `ticket` back. A claim belongs to a run that has its threads, so a disk below its
    /// floor does not, because the wait would free nothing. A disk that can never serve it does.
    pub(crate) fn holding(&self, ticket: &Ticket) -> Option<Reason> {
        let reason = self.blockages(&ticket.disk)?;
        let starts = ticket.supplemental_parent().is_none();
        (starts || unusable(&reason).is_some()).then_some(reason)
    }

    /// What is wrong at `path`, and the disk there when it is known.
    fn path_blockage(&self, path: &Path, floor: DiskFloor) -> Option<(Option<u64>, Reason)> {
        match self.paths.get(path) {
            Some(Ok(Some(space))) => {
                let mut space = space.clone();
                space.floor = floor.of(space.total);
                let disk = space.filesystem_device;
                space.blocked().map(|reason| (Some(disk), reason))
            }
            Some(Ok(None)) => None,
            reading => {
                let reason = Reason::DiskUnknown {
                    path: path.to_path_buf(),
                    why: match reading {
                        Some(Err(why)) if why.trim().is_empty() => {
                            "the disk probe failed without an error message".into()
                        }
                        Some(Err(why)) => why.clone(),
                        _ => "the output path changed since its last verified reading".into(),
                    },
                };
                Some((None, reason))
            }
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn fixture(paths: impl IntoIterator<Item = (PathBuf, Reading)>) -> Self {
        Self {
            paths: paths.into_iter().collect(),
        }
    }
}

/// Each reason once for a disk, however many of the paths lie on it.
fn once_a_disk(found: impl IntoIterator<Item = (Option<u64>, Reason)>) -> Vec<Reason> {
    let mut seen = HashSet::<(u64, Discriminant<Reason>)>::new();
    let mut reasons = Vec::new();
    for (disk, reason) in found {
        let is_new = match disk {
            Some(disk) => seen.insert((disk, discriminant(&reason))),
            None => !reasons.contains(&reason),
        };
        if is_new {
            reasons.push(reason);
        }
    }
    reasons
}

/// The filesystem policies of one live run, and with `claims` those of its active inherited claims.
pub(crate) fn policies_for<'a>(
    leases: &'a [fastgate_schedule::schedule::Live],
    registration: &'a Registration,
    claims: bool,
) -> impl Iterator<Item = &'a DiskPolicy> {
    leases.iter().filter_map(move |live| {
        let ticket = &live.lease.ticket;
        (ticket.registration() == *registration
            || (claims && ticket.supplemental_parent() == Some(registration)))
        .then_some(ticket.disk.as_ref())
        .flatten()
    })
}

/// How long a run that works waits for a disk to say what it has left.
const SOON: Duration = Duration::from_millis(100);

/// Whether a command may start inside a run that writes to the disks of `policies`. The floor holds
/// back no such command, but on a full disk it would only fail, and that looks like a fault of what
/// it checks. A disk is read once a second at most, and one that does not answer refuses nothing.
pub(crate) fn has_room<'a>(
    policies: impl IntoIterator<Item = &'a DiskPolicy>,
) -> fastgate_diag::Result<()> {
    static READER: OnceLock<ProbeReader> = OnceLock::new();
    static READ: Mutex<BTreeMap<PathBuf, (Instant, Arc<Pending>)>> = Mutex::new(BTreeMap::new());
    let reader = READER.get_or_init(ProbeReader::default);
    let mut read = lock(&READ);
    for policy in policies {
        for path in policy.paths() {
            let now = Instant::now();
            let last = read.remove(path);
            let last =
                last.filter(|(asked, _)| now.duration_since(*asked) < Duration::from_secs(1));
            let (asked, answer) =
                last.unwrap_or_else(|| (now, reader.submit(path, disk_deadline())));
            let space = answer.wait(asked + SOON);
            read.insert(path.clone(), (asked, answer));
            if let Ok(Some(space)) = space {
                space.starts(policy.floor())?;
            }
        }
    }
    Ok(())
}

/// The looks that one target's starts take at the disks they write to.
#[derive(Debug, Default)]
pub(crate) struct Looks(Mutex<Option<Instant>>);

impl Looks {
    /// For a start of its own.
    pub(crate) fn now(&self, disks: &[DiskPolicy]) -> fastgate_diag::Result<()> {
        *lock(&self.0) = Some(Instant::now());
        has_room(disks)
    }

    /// For one of many cases, whose start must cost nothing: looks only when the last look is as old
    /// as the one after which a run looks again.
    pub(crate) fn now_and_then(&self, disks: &[DiskPolicy]) -> fastgate_diag::Result<()> {
        let mut last = lock(&self.0);
        if last.is_some_and(|last| last.elapsed() < Watched::EVERY) {
            return Ok(());
        }
        *last = Some(Instant::now());
        drop(last);
        has_room(disks)
    }
}

/// Reads the disks of a run that works. The run goes on when one falls below its floor, because
/// its wait would free nothing, and says at its end what was left.
#[derive(Debug, Default)]
pub(crate) struct Watched {
    asked: Vec<(DiskFloor, Arc<Pending>)>,
    next: Option<Instant>,
    low: Option<String>,
}

impl Watched {
    const EVERY: Duration = Duration::from_secs(5);

    /// Never waits for a disk: each look takes what the one before it asked for.
    pub(crate) fn look(&mut self, store: &Store, registration: &Registration) {
        let now = Instant::now();
        if self.next.is_some_and(|next| now < next) {
            return;
        }
        self.next = Some(now + Self::EVERY);
        self.take();
        self.ask(store, registration);
    }

    /// The look once the command ended, which also says what it left behind since the last one.
    pub(crate) fn last_look(&mut self, store: &Store, registration: &Registration) {
        self.take();
        self.ask(store, registration);
        let end = Instant::now() + SOON;
        for (_, read) in &self.asked {
            let _ = read.wait(end);
        }
        self.take();
    }

    fn take(&mut self) {
        let asked = std::mem::take(&mut self.asked);
        self.low = self.low.take().or_else(|| low(&asked));
    }

    fn ask(&mut self, store: &Store, registration: &Registration) {
        static READER: OnceLock<ProbeReader> = OnceLock::new();
        if self.low.is_some() {
            return;
        }
        let Ok(scan) = store.scan() else { return };
        let (reader, end) = (READER.get_or_init(ProbeReader::default), disk_deadline());
        for policy in policies_for(&scan.leases, registration, true) {
            let reads = reader.submit_paths(policy.paths(), end).into_iter();
            self.asked
                .extend(reads.map(|(_, read)| (policy.floor(), read)));
        }
    }

    /// What the first disk that fell below its floor had left then, and its floor.
    pub(crate) fn low(self) -> Option<String> {
        self.low
    }
}

/// Each disk of `reads` that is below its floor.
fn low(reads: &[(DiskFloor, Arc<Pending>)]) -> Option<String> {
    let low = reads.iter().filter_map(|(floor, read)| {
        let space = read.ready()?;
        let floor = floor.of(space.total);
        let reason = Reason::DiskFloor {
            path: space.path,
            available: space.available,
            floor,
        };
        (space.available < floor).then_some((Some(space.filesystem_device), reason))
    });
    let low: Vec<_> = once_a_disk(low).iter().map(reason_text).collect();
    (!low.is_empty()).then(|| low.join(". "))
}

fn disk_deadline() -> Instant {
    Instant::now() + fastgate_base::bounded_io::remaining(fastgate_base::bounded_io::READ_TIMEOUT)
}

#[derive(Debug, Default)]
struct Pending {
    measured: Mutex<Option<Reading>>,
    changed: Condvar,
}

impl Pending {
    fn finish(&self, reading: Reading) {
        if let Ok(mut value) = self.measured.lock() {
            *value = Some(reading);
            self.changed.notify_all();
        }
    }

    /// The space read so far; `None` too for a disk that could not be read or that is memory.
    fn ready(&self) -> Option<Space> {
        let measured = self.measured.lock().ok()?;
        measured.clone()?.ok().flatten()
    }

    fn wait(&self, end: Instant) -> Reading {
        let failed = |_| "disk probe state could not be read".to_owned();
        let value = self.measured.lock().map_err(failed)?;
        let remaining = end.saturating_duration_since(Instant::now());
        let (value, _) = self
            .changed
            .wait_timeout_while(value, remaining, |slot| slot.is_none())
            .map_err(|_| "disk probe state could not be read".to_owned())?;
        value
            .clone()
            .unwrap_or_else(|| Err("disk reading deadline elapsed".into()))
    }
}

/// A disk prober a reader keeps between looks. A probe still running from an earlier look is
/// waited on again instead of started again, so a stalled mount holds one probe and the pool's two
/// threads, not two more threads at every look.
#[derive(Default)]
pub struct DiskProbes(ProbeReader);

impl DiskProbes {
    // The queue's snapshot view reads it, and the off-Linux build of this tree has no view yet.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn reader(&self) -> &ProbeReader {
        &self.0
    }
}

/// Reuse in-flight work only within this observer. A caller's previous poll can leave a kernel
/// operation blocked, but it cannot consume readers for a different caller or for memory records.
#[derive(Default)]
pub(crate) struct ProbeReader {
    workers: fastgate_base::bounded_io::DiskWorkers,
    jobs: Mutex<BTreeMap<PathBuf, Weak<Pending>>>,
}

impl ProbeReader {
    pub(crate) fn observe<'a>(
        &self,
        policies: impl IntoIterator<Item = &'a DiskPolicy>,
    ) -> ProbeSet {
        let end = disk_deadline();
        let paths = self
            .submit_paths(policies.into_iter().flat_map(|policy| policy.paths()), end)
            .into_iter()
            .map(|(path, read)| (path, read.wait(end)))
            .collect();
        ProbeSet { paths }
    }

    fn submit_paths<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a PathBuf>,
        end: Instant,
    ) -> Vec<(PathBuf, Arc<Pending>)> {
        let mut seen = BTreeSet::new();
        paths
            .into_iter()
            .filter(|path| seen.insert((*path).clone()))
            .map(|path| (path.clone(), self.submit(path, end)))
            .collect()
    }

    fn submit(&self, path: &Path, end: Instant) -> Arc<Pending> {
        let pending = Arc::new(Pending::default());
        let Ok(mut jobs) = self.jobs.lock() else {
            pending.finish(Err("disk probe registry is unavailable".into()));
            return pending;
        };
        jobs.retain(|_, job| job.strong_count() > 0);
        if let Some(running) = jobs.get(path).and_then(Weak::upgrade) {
            return running;
        }
        jobs.insert(path.to_owned(), Arc::downgrade(&pending));
        drop(jobs);
        let work = pending.clone();
        let path = path.to_owned();
        if let Err(error) = self.workers.submit(end, move || {
            let read = Space::fixture(&path)
                .map_or_else(|| Space::read_now(&path), |space| Ok(Some(space)));
            work.finish(read.map_err(|error| error.to_string()));
        }) {
            pending.finish(Err(error.to_string()));
        }
        pending
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Space {
    pub path: PathBuf,
    pub filesystem_device: u64,
    pub total: u64,
    #[serde(skip_serializing)]
    pub user_capacity_ceiling: u64,
    pub available: u64,
    pub floor: u64,
}

impl Space {
    pub fn read(path: &Path, floor: DiskFloor) -> io::Result<Option<Self>> {
        let end = disk_deadline();
        let mut space = ProbeReader::default()
            .submit(path, end)
            .wait(end)
            .map_err(io::Error::other)?;
        if let Some(space) = &mut space {
            space.floor = floor.of(space.total);
        }
        Ok(space)
    }

    /// In a test build, `FG_TEST_DISK_LEFT` names a file. Once it exists, every disk has 100 GiB, and
    /// as many bytes free as the file says. A path after the number is the only disk that it says
    /// so of.
    fn fixture(path: &Path) -> Option<Self> {
        if !cfg!(feature = "test-queue") {
            return None;
        }
        let said = std::fs::read_to_string(std::env::var_os("FG_TEST_DISK_LEFT")?).ok()?;
        let (left, disk) = said.trim().split_once(' ').unwrap_or((said.trim(), ""));
        if !path.starts_with(disk) {
            return None;
        }
        Some(Self {
            path: path.to_path_buf(),
            filesystem_device: 0,
            total: 100 << 30,
            user_capacity_ceiling: 100 << 30,
            available: left.parse().ok()?,
            floor: 0,
        })
    }

    #[cfg(unix)]
    fn read_now(path: &Path) -> io::Result<Option<Self>> {
        #[cfg(all(test, unix))]
        test_probe::before_read(path);
        let probe = existing(path)?;
        if fs::statfs(probe)?.f_type == 0x0102_1994 {
            return Ok(None);
        }
        let stat = fs::statvfs(probe)?;
        Self::from_blocks(path, std::fs::metadata(probe)?.dev(), &stat).map(Some)
    }

    /// Windows reports a volume's capacity, not its blocks; the reserve kept from users is not
    /// reported, so the user ceiling is the whole capacity.
    #[cfg(windows)]
    fn read_now(path: &Path) -> io::Result<Option<Self>> {
        let probe = existing(path)?;
        let canonical = probe.canonicalize()?;
        let id = fastgate_base::fs::file::id_following(&canonical)?;
        let disks = sysinfo::Disks::new_with_refreshed_list().map_err(io::Error::other)?;
        let disk = disks
            .iter()
            .filter_map(|disk| {
                let mount = disk.mount_point().canonicalize().ok()?;
                canonical
                    .starts_with(&mount)
                    .then_some((mount.components().count(), disk))
            })
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, disk)| disk)
            .ok_or_else(|| io::Error::other("the system did not report this volume's capacity"))?;
        let total = disk.total_space();
        if total == 0 {
            return Err(io::Error::other("the system returned zero volume capacity"));
        }
        Ok(Some(Self {
            path: path.to_path_buf(),
            filesystem_device: id.device,
            total,
            user_capacity_ceiling: total,
            available: disk.available_space(),
            floor: 0,
        }))
    }

    #[cfg(unix)]
    fn from_blocks(path: &Path, device: u64, stat: &fs::StatVfs) -> io::Result<Self> {
        if stat.f_bavail > stat.f_bfree || stat.f_bfree > stat.f_blocks || stat.f_frsize == 0 {
            return Err(io::Error::other(
                "filesystem returned inconsistent free-space counters",
            ));
        }
        let bytes = |blocks: u64| {
            blocks
                .checked_mul(stat.f_frsize)
                .ok_or_else(|| io::Error::other("filesystem capacity overflowed"))
        };
        let total = bytes(stat.f_blocks)?;
        let reserved = bytes(stat.f_bfree - stat.f_bavail)?;
        Ok(Self {
            path: path.to_path_buf(),
            filesystem_device: device,
            total,
            user_capacity_ceiling: total - reserved,
            available: bytes(stat.f_bavail)?,
            floor: 0,
        })
    }

    /// Whether the disk has room for one more command of a run whose disks keep `floor` free.
    fn starts(&self, floor: DiskFloor) -> fastgate_diag::Result<()> {
        const LEAST: u64 = 512 << 20;
        let least = floor.of(self.total).min(self.total / 100).min(LEAST);
        if self.available >= least {
            return Ok(());
        }
        let bytes = fastgate_base::format::bytes;
        let cause = format!(
            "{} has {} free, and a command starts only with {}",
            self.path.display(),
            bytes(self.available),
            bytes(least)
        );
        Err(Box::new(Diagnostic::error(&code::DISK_FULL, cause)))
    }

    fn blocked(self) -> Option<Reason> {
        if self.floor > self.user_capacity_ceiling {
            return Some(Reason::DiskImpossible {
                path: self.path,
                capacity: self.user_capacity_ceiling,
                floor: self.floor,
            });
        }
        // At zero available blocks a filesystem can clamp the reported reserve difference.
        // A floor within that upper bound cannot be proved attainable from this observation.
        if self.available == 0 && self.floor > 0 {
            return Some(Reason::DiskUnknown {
                path: self.path,
                why: "no caller-available blocks and the attainable disk floor cannot be verified"
                    .into(),
            });
        }
        (self.available < self.floor).then_some(Reason::DiskFloor {
            path: self.path,
            available: self.available,
            floor: self.floor,
        })
    }
}

fn existing(path: &Path) -> io::Result<&Path> {
    for candidate in path.ancestors() {
        match std::fs::metadata(candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A symlink without a known destination cannot prove its output filesystem.
                if candidate.symlink_metadata().is_ok() {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other(
        "no existing ancestor for this output path",
    ))
}

#[cfg(all(test, unix))]
pub(crate) mod test_probe {
    use super::*;

    type Hook = Arc<dyn Fn(&Path) + Send + Sync>;
    static HOOK: Mutex<Option<(Vec<PathBuf>, Hook)>> = Mutex::new(None);
    /// Held while a hook is installed, so tests that install one take turns.
    static FIXTURE: Mutex<()> = Mutex::new(());

    pub(crate) struct Installed {
        _turn: std::sync::MutexGuard<'static, ()>,
    }

    pub(crate) fn install(
        paths: Vec<PathBuf>,
        hook: impl Fn(&Path) + Send + Sync + 'static,
    ) -> Installed {
        let turn = fastgate_base::sync::lock(&FIXTURE);
        let old = HOOK.lock().expect("hook").replace((paths, Arc::new(hook)));
        assert!(old.is_none(), "one disk probe fixture");
        Installed { _turn: turn }
    }

    impl Drop for Installed {
        fn drop(&mut self) {
            HOOK.lock().expect("hook").take();
        }
    }

    pub(super) fn before_read(path: &Path) {
        let hook = HOOK
            .lock()
            .expect("hook")
            .as_ref()
            .filter(|(wanted, _)| wanted.iter().any(|candidate| candidate == path))
            .map(|(_, hook)| hook.clone());
        if let Some(hook) = hook {
            hook(path);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use fastgate_base::amount::Amount;

    /// What a run says of its disks: each one below its floor once, a full one too. A disk that did
    /// not answer yet, that could not be read or that is memory says nothing.
    #[test]
    fn a_working_run_names_each_low_disk_once() {
        let space = |path: &str, filesystem_device, available| Space {
            path: path.into(),
            filesystem_device,
            total: 100 << 30,
            user_capacity_ceiling: 90 << 30,
            available,
            floor: 0,
        };
        let read = |reading: Reading| {
            let pending = Pending::default();
            pending.finish(reading);
            (DiskFloor::NORMAL, Arc::new(pending))
        };
        let mut reads = vec![
            (DiskFloor::NORMAL, Arc::new(Pending::default())),
            read(Err("no such disk".into())),
            read(Ok(None)),
            read(Ok(Some(space("/roomy", 1, 5 << 30)))),
        ];
        assert_eq!(low(&reads), None);
        reads.push(read(Ok(Some(space("/home", 2, 4 << 30)))));
        reads.push(read(Ok(Some(space("/home/build", 2, 4 << 30)))));
        reads.push(read(Ok(Some(space("/full", 3, 0)))));
        let said = "/home has 4.0 GiB free, below the disk floor of 5.0 GiB. \
                    /full has 0 B free, below the disk floor of 5.0 GiB";
        assert_eq!(low(&reads).as_deref(), Some(said));
    }

    /// A command needs 1 % of the disk or 512 MiB, whichever is less, and never more than the floor
    /// that a new run needs.
    #[test]
    fn a_command_starts_until_the_disk_is_full() {
        const MIB: u64 = 1 << 20;
        let least = |total: u64, floor| {
            let starts = |available| {
                let space = Space {
                    path: "/disk".into(),
                    filesystem_device: 1,
                    total,
                    user_capacity_ceiling: total,
                    available,
                    floor: 0,
                };
                space.starts(floor)
            };
            (0..=total / MIB).find(|mib| starts(mib * MIB).is_ok())
        };
        assert_eq!(least(100 << 30, DiskFloor::NORMAL), Some(512));
        assert_eq!(least(10_000 * MIB, DiskFloor::NORMAL), Some(100));
        assert_eq!(least(100 << 30, Amount::Count(3 * MIB).into()), Some(3));
        assert_eq!(least(100 << 30, Amount::Percent(0).into()), Some(0));
    }

    #[test]
    fn a_kept_reader_reuses_a_stalled_probe_instead_of_starting_another() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().to_path_buf();
        let reads = Arc::new(AtomicUsize::new(0));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let (seen, gate) = (Arc::clone(&reads), Arc::clone(&release));
        let _hook = test_probe::install(vec![path.clone()], move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            let _ = gate
                .1
                .wait_timeout_while(
                    gate.0.lock().expect("gate"),
                    Duration::from_secs(4),
                    |released| !*released,
                )
                .expect("released");
        });
        let policy = policy(Amount::Count(1).into(), [path])
            .expect("policy")
            .expect("a floor");
        let probes = DiskProbes::default();
        let soon = || Some(Instant::now() + Duration::from_millis(200));
        for _ in 0..2 {
            fastgate_base::bounded_io::within(soon(), || probes.reader().observe([&policy]));
        }
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "the stalled probe is reused"
        );
        *release.0.lock().expect("gate") = true;
        release.1.notify_all();
    }

    #[test]
    fn the_threshold_is_inclusive() {
        let path = Path::new("/out");
        let at = Space {
            path: path.into(),
            filesystem_device: 1,
            total: 100,
            user_capacity_ceiling: 100,
            available: 5,
            floor: 5,
        };
        let below = Space {
            available: 4,
            ..at.clone()
        };
        assert!(at.blocked().is_none());
        assert!(matches!(
            below.blocked(),
            Some(Reason::DiskFloor {
                available: 4,
                floor: 5,
                ..
            })
        ));
    }

    #[test]
    fn blocks_reserved_from_the_caller_lower_the_attainable_floor() {
        let stat = fs::StatVfs {
            f_bsize: 512,
            f_frsize: 512,
            f_blocks: 100,
            f_bfree: 15,
            f_bavail: 5,
            f_files: 0,
            f_ffree: 0,
            f_favail: 0,
            f_fsid: 1,
            f_flag: fs::StatVfsMountFlags::empty(),
            f_namemax: 255,
        };
        let path = Path::new("/reserved");
        let mut space = Space::from_blocks(path, 1, &stat).expect("valid counters");
        space.floor = 48640;
        assert!(matches!(
            space.blocked(),
            Some(Reason::DiskImpossible {
                capacity: 46080,
                floor: 48640,
                ..
            })
        ));
        let clamped = fs::StatVfs {
            f_bfree: 5,
            f_bavail: 0,
            ..stat
        };
        let mut space = Space::from_blocks(path, 1, &clamped).expect("zero caller blocks");
        space.floor = 5120;
        assert!(matches!(space.blocked(), Some(Reason::DiskUnknown { .. })));
    }

    #[test]
    fn a_disk_reading_reports_only_real_blocks_and_explains_failed_probes() {
        let path = PathBuf::from("/out");
        let policy = policy(DiskFloor::NORMAL, [path.clone()]).unwrap().unwrap();
        let reason = |reading| {
            let probes = ProbeSet {
                paths: BTreeMap::from([(path.clone(), reading)]),
            };
            probes.blocked(&policy).as_ref().map(reason_text)
        };
        let space = Space {
            path: path.clone(),
            filesystem_device: 1,
            total: 500 << 30,
            user_capacity_ceiling: 500 << 30,
            available: 446 << 30,
            floor: 0,
        };
        assert_eq!(reason(Ok(Some(space))), None);
        assert!(
            reason(Err("deadline elapsed".into()))
                .unwrap()
                .ends_with("deadline elapsed")
        );
        let unknown = reason(Err(String::new())).unwrap();
        assert!(unknown.contains("probe failed"), "{unknown}");
    }

    #[test]
    fn a_dangling_output_link_does_not_use_its_parents_space() {
        let temp = tempfile::tempdir().expect("temp");
        let path = temp.path().join("target");
        std::os::unix::fs::symlink(temp.path().join("absent"), &path).expect("link");
        let policy = policy(DiskFloor::NORMAL, [path.clone()])
            .expect("policy")
            .expect("enabled");
        assert!(
            matches!(blocked(&policy), Some(Reason::DiskUnknown { path: found, .. }) if found == path)
        );
    }
}
