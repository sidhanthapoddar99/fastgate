//! Admission on the filesystems that receive this run's outputs.

use crate::Store;
use crate::schedule::Reason;
use crate::store::DiskReserves;
use fast_gate_config::amount::Amount;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use rustix::fs;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Policy {
    floor: Amount,
    paths: BTreeSet<PathBuf>,
}

impl Policy {
    pub(crate) fn new(
        floor: Amount,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> io::Result<Option<Self>> {
        if floor.of(100) == 0 {
            return Ok(None);
        }
        let paths = paths
            .into_iter()
            .map(std::path::absolute)
            .collect::<io::Result<_>>()?;
        Ok(Some(Self { floor, paths }))
    }

    pub(crate) fn floor(&self) -> Amount {
        self.floor
    }

    pub(crate) fn covers(&self, requested: &Self) -> bool {
        self.floor == requested.floor && requested.paths.is_subset(&self.paths)
    }

    pub fn blocked(&self) -> Option<Reason> {
        ProbeSet::observe(std::iter::once(self)).blocked(self)
    }

    pub fn needs_reclamation(&self) -> bool {
        self.blocked()
            .is_some_and(|reason| unusable(&reason).is_none())
    }

    pub(crate) fn reclaim(&self, store: &Store, reader: &ProbeReader) {
        if reader
            .observe(std::iter::once(self))
            .blocked(self)
            .is_some_and(|reason| unusable(&reason).is_none())
        {
            // The RAM build cache is on tmpfs and cannot reclaim space on this disk.
            store.prune_for_space();
        }
    }
}

type Reading = Result<Option<Space>, String>;

/// One bounded set of filesystem readings, collected outside account admission.
#[derive(Default)]
pub(crate) struct ProbeSet {
    paths: BTreeMap<PathBuf, Reading>,
}

impl ProbeSet {
    pub(crate) fn observe<'a>(policies: impl IntoIterator<Item = &'a Policy>) -> Self {
        ProbeReader::default().observe(policies)
    }

    pub(crate) fn for_waiter<'a>(
        reader: &ProbeReader,
        own: Option<&'a Policy>,
        peers: impl Iterator<Item = &'a Policy>,
    ) -> Self {
        Self::for_launch(reader, own, peers)
    }

    pub(crate) fn for_launch<'a>(
        reader: &ProbeReader,
        own: impl IntoIterator<Item = &'a Policy>,
        peers: impl Iterator<Item = &'a Policy>,
    ) -> Self {
        static PEERS: OnceLock<ProbeReader> = OnceLock::new();
        let end = disk_deadline();
        let paths: BTreeSet<_> = own.into_iter().flat_map(|policy| &policy.paths).collect();
        let required = reader.submit_paths(paths.iter().copied(), end);
        let other = PEERS.get_or_init(ProbeReader::default).submit_paths(
            peers
                .flat_map(|peer| &peer.paths)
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

    pub(crate) fn blocked(&self, policy: &Policy) -> Option<Reason> {
        self.blockages(std::iter::once(policy))
    }

    pub(crate) fn blockages<'a>(
        &self,
        policies: impl IntoIterator<Item = &'a Policy>,
    ) -> Option<Reason> {
        self.blockages_with(policies, &DiskReserves::default())
    }

    pub(crate) fn blockages_with<'a>(
        &self,
        policies: impl IntoIterator<Item = &'a Policy>,
        reserves: &DiskReserves,
    ) -> Option<Reason> {
        let mut reasons = Vec::new();
        for policy in policies {
            for path in &policy.paths {
                if let Some(reason) = self.path_blockage(path, policy.floor, reserves)
                    && !reasons.contains(&reason)
                {
                    reasons.push(reason);
                }
            }
        }
        match reasons.len() {
            0 => None,
            1 => reasons.pop(),
            _ => Some(Reason::DiskPaths { reasons }),
        }
    }

    fn pressure_devices(&self, policy: &Policy, reserves: &DiskReserves) -> BTreeSet<u64> {
        let Some(reason) = self.blockages_with(std::iter::once(policy), reserves) else {
            return BTreeSet::new();
        };
        if unusable(&reason).is_some() {
            return BTreeSet::new();
        }
        policy
            .paths
            .iter()
            .filter_map(|path| {
                let reason = self.path_blockage(path, policy.floor, reserves)?;
                match (reason, self.paths.get(path)) {
                    (Reason::DiskFloor { .. }, Some(Ok(Some(space)))) => {
                        Some(space.filesystem_device)
                    }
                    _ => None,
                }
            })
            .collect()
    }

    pub(crate) fn try_incremental_sweep(
        self,
        policy: &Policy,
        reserves: &DiskReserves,
        allow_full: bool,
        observe: impl Fn() -> Self,
        mut sweep: impl FnMut(BTreeSet<u64>, bool),
    ) -> Self {
        let devices = self.pressure_devices(policy, reserves);
        if devices.is_empty() {
            return self;
        }
        sweep(devices, false);
        let fresh = observe();
        let devices = fresh.pressure_devices(policy, reserves);
        if allow_full && !devices.is_empty() {
            sweep(devices, true);
            observe()
        } else {
            fresh
        }
    }

    pub(crate) fn check_with<'a>(
        &self,
        policies: impl IntoIterator<Item = &'a Policy>,
        reserves: &DiskReserves,
    ) -> fast_gate_diag::Result<()> {
        let Some(reason) = self.blockages_with(policies, reserves) else {
            return Ok(());
        };
        Err(unusable(&reason).unwrap_or_else(|| {
            Box::new(Diagnostic::error(
                &code::WOULD_WAIT,
                crate::view::reason_text(&reason),
            ))
        }))
    }

    fn path_blockage(&self, path: &Path, floor: Amount, reserves: &DiskReserves) -> Option<Reason> {
        match self.paths.get(path) {
            Some(Ok(Some(space))) => {
                let mut space = space.clone();
                space.floor = floor.of(space.total);
                space.available = space
                    .available
                    .saturating_sub(reserves.bytes(space.filesystem_device));
                space.blocked()
            }
            Some(Ok(None)) => None,
            reading => Some(Reason::DiskUnknown {
                path: path.to_path_buf(),
                why: reading
                    .and_then(|result| result.as_ref().err())
                    .cloned()
                    .unwrap_or_else(|| {
                        "the output path changed since its last verified reading".into()
                    }),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(paths: impl IntoIterator<Item = (PathBuf, Reading)>) -> Self {
        Self {
            paths: paths.into_iter().collect(),
        }
    }
}

/// The filesystem policy of one live run includes its active inherited claims.
pub(crate) fn registered_policies<'a>(
    leases: &'a [crate::schedule::Live],
    registration: &'a crate::model::Registration,
) -> impl Iterator<Item = &'a Policy> {
    leases.iter().filter_map(|live| {
        let ticket = &live.lease.ticket;
        (ticket.registration() == *registration
            || ticket.supplemental_parent() == Some(registration))
        .then_some(ticket.disk.as_ref())
        .flatten()
    })
}

fn disk_deadline() -> Instant {
    Instant::now() + crate::bounded_io::remaining(crate::bounded_io::READ_TIMEOUT)
}

#[derive(Default)]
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
    pub(crate) fn reader(&self) -> &ProbeReader {
        &self.0
    }
}

/// Reuse in-flight work only within this observer. A caller's previous poll can leave a kernel
/// operation blocked, but it cannot consume readers for a different caller or for memory records.
#[derive(Default)]
pub(crate) struct ProbeReader {
    workers: crate::bounded_io::DiskWorkers,
    jobs: Mutex<BTreeMap<PathBuf, Weak<Pending>>>,
}

impl ProbeReader {
    pub(crate) fn observe<'a>(&self, policies: impl IntoIterator<Item = &'a Policy>) -> ProbeSet {
        let end = disk_deadline();
        let paths = self
            .submit_paths(policies.into_iter().flat_map(|policy| &policy.paths), end)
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
            work.finish(
                Space::read_now(&path, Amount::Count(0)).map_err(|error| error.to_string()),
            );
        }) {
            pending.finish(Err(error.to_string()));
        }
        pending
    }
}

pub(crate) fn unusable(reason: &Reason) -> Option<Box<Diagnostic>> {
    fn permanent(reason: &Reason) -> Option<&'static fast_gate_diag::Code> {
        match reason {
            Reason::DiskImpossible { .. } => Some(&code::NEVER_FITS),
            Reason::DiskUnknown { .. } => Some(&code::MACHINE_UNREADABLE),
            Reason::DiskPaths { reasons } => reasons
                .iter()
                .filter_map(permanent)
                .max_by_key(|diagnostic| diagnostic.id == code::NEVER_FITS.id),
            _ => None,
        }
    }
    permanent(reason)
        .map(|code| Box::new(Diagnostic::error(code, crate::view::reason_text(reason))))
}

#[derive(Clone, Debug, Serialize)]
pub struct Space {
    pub path: PathBuf,
    pub filesystem_device: u64,
    pub total: u64,
    pub user_capacity_ceiling: u64,
    pub available: u64,
    pub floor: u64,
}

impl Space {
    pub fn read(path: &Path, floor: Amount) -> io::Result<Option<Self>> {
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

    pub(crate) fn read_pinned(
        fd: std::sync::Arc<rustix::fd::OwnedFd>,
        path: PathBuf,
        floor: Amount,
    ) -> io::Result<Option<Self>> {
        crate::bounded_io::read_before(crate::bounded_io::cutoff_for(disk_deadline())?, move || {
            let fd = &*fd;
            if fs::fstatfs(fd)?.f_type == 0x0102_1994 {
                return Ok(None);
            }
            Self::from_blocks(&path, fs::fstat(fd)?.st_dev, &fs::fstatvfs(fd)?, floor).map(Some)
        })
    }

    fn read_now(path: &Path, floor: Amount) -> io::Result<Option<Self>> {
        #[cfg(test)]
        test_probe::before_read(path);
        let probe = existing(path)?;
        if fs::statfs(probe)?.f_type == 0x0102_1994 {
            return Ok(None);
        }
        let stat = fs::statvfs(probe)?;
        Self::from_blocks(path, std::fs::metadata(probe)?.dev(), &stat, floor).map(Some)
    }

    fn from_blocks(
        path: &Path,
        device: u64,
        stat: &fs::StatVfs,
        floor: Amount,
    ) -> io::Result<Self> {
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
            floor: floor.of(total),
        })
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

#[cfg(test)]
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
        let turn = FIXTURE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_sweep_rechecks_before_escalating_and_needs_permission_for_full() {
        let path = PathBuf::from("/output");
        let policy = Policy::new(Amount::Count(30), [path.clone()])
            .unwrap()
            .unwrap();
        let reserves = DiskReserves::default();
        let sample = |available| {
            ProbeSet::fixture([(
                path.clone(),
                Ok(Some(Space {
                    path: path.clone(),
                    filesystem_device: 7,
                    total: 100,
                    user_capacity_ceiling: 100,
                    available,
                    floor: 30,
                })),
            )])
        };
        for (start, after, full, expected) in [
            (31, 31, true, vec![]),
            (20, 31, true, vec![false]),
            (20, 21, false, vec![false]),
            (20, 21, true, vec![false, true]),
        ] {
            let mut phases = Vec::new();
            let observed = sample(start).try_incremental_sweep(
                &policy,
                &reserves,
                full,
                || sample(after),
                |devices, all| {
                    assert_eq!(devices, [7].into());
                    phases.push(all);
                },
            );
            assert_eq!(phases, expected);
            assert_eq!(observed.blocked(&policy).is_none(), after >= 30);
        }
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
        let policy = Policy::new(Amount::Count(1), [path])
            .expect("policy")
            .expect("a floor");
        let probes = DiskProbes::default();
        let soon = || Some(Instant::now() + Duration::from_millis(200));
        for _ in 0..2 {
            crate::bounded_io::within(soon(), || probes.reader().observe([&policy]));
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
        let space =
            Space::from_blocks(path, 1, &stat, Amount::Percent(95)).expect("valid counters");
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
        let space =
            Space::from_blocks(path, 1, &clamped, Amount::Percent(10)).expect("zero caller blocks");
        assert!(matches!(space.blocked(), Some(Reason::DiskUnknown { .. })));
    }

    #[test]
    fn a_dangling_output_link_does_not_use_its_parents_space() {
        let temp = tempfile::tempdir().expect("temp");
        let path = temp.path().join("target");
        std::os::unix::fs::symlink(temp.path().join("absent"), &path).expect("link");
        let policy = Policy::new(Amount::Percent(5), [path.clone()])
            .expect("policy")
            .expect("enabled");
        assert!(
            matches!(policy.blocked(), Some(Reason::DiskUnknown { path: found, .. }) if found == path)
        );
    }
}
