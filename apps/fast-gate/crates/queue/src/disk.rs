//! Admission on the filesystems that receive this run's outputs.

use crate::Store;
use crate::schedule::Reason;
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

    pub(crate) fn covers(&self, requested: &Self) -> bool {
        self.floor == requested.floor && requested.paths.is_subset(&self.paths)
    }

    pub fn blocked(&self) -> Option<Reason> {
        ProbeSet::observe(std::iter::once(self)).blocked(self)
    }

    pub(crate) fn check(&self, evidence: &ProbeSet) -> fast_gate_diag::Result<()> {
        let Some(reason) = evidence.blocked(self) else {
            return Ok(());
        };
        Err(unusable(&reason).unwrap_or_else(|| {
            Box::new(Diagnostic::error(
                &code::WOULD_WAIT,
                crate::view::reason_text(&reason),
            ))
        }))
    }

    pub(crate) fn reclaim(&self, store: &Store) {
        if matches!(self.blocked(), Some(Reason::DiskFloor { .. })) {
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
        let end = disk_deadline();
        let paths = submit_paths(policies, end)
            .into_iter()
            .map(|(path, read)| (path, read.wait(end)))
            .collect();
        Self { paths }
    }

    pub(crate) fn for_waiter<'a>(
        own: Option<&'a Policy>,
        peers: impl Iterator<Item = &'a Policy>,
    ) -> Self {
        let end = disk_deadline();
        let submitted = submit_paths(own.into_iter().chain(peers), end);
        let (required, other): (Vec<_>, Vec<_>) = submitted
            .into_iter()
            .partition(|(path, _)| own.is_some_and(|policy| policy.paths.contains(path)));
        let mut paths: BTreeMap<_, _> = required
            .into_iter()
            .map(|(path, read)| (path, read.wait(end)))
            .collect();
        // Let other local paths take part in this decision without donating the caller's
        // deadline to another ticket's mount. An unfinished peer stays unverified.
        let peer_end = end.min(Instant::now() + Duration::from_millis(20));
        paths.extend(
            other
                .into_iter()
                .map(|(path, read)| (path, read.wait(peer_end))),
        );
        Self { paths }
    }

    pub(crate) fn blocked(&self, policy: &Policy) -> Option<Reason> {
        policy
            .paths
            .iter()
            .find_map(|path| match self.paths.get(path) {
                Some(Ok(Some(space))) => {
                    let mut space = space.clone();
                    space.floor = policy.floor.of(space.total);
                    space.blocked()
                }
                Some(Ok(None)) => None,
                reading => {
                    let why = reading
                        .and_then(|result| result.as_ref().err())
                        .cloned()
                        .unwrap_or_else(|| {
                            "the output path changed since its last verified reading".into()
                        });
                    Some(Reason::DiskUnknown {
                        path: path.clone(),
                        why,
                    })
                }
            })
    }
}

fn submit_paths<'a>(
    policies: impl IntoIterator<Item = &'a Policy>,
    end: Instant,
) -> Vec<(PathBuf, Arc<Pending>)> {
    let mut seen = BTreeSet::new();
    policies
        .into_iter()
        .flat_map(|policy| &policy.paths)
        .filter(|path| seen.insert((*path).clone()))
        .map(|path| (path.clone(), submit(path, end)))
        .collect()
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

fn submit(path: &Path, end: Instant) -> Arc<Pending> {
    // Repeated observations of a stuck path share one job. Disk jobs have their own pool so a
    // wedged filesystem cannot consume the readers used for admission records or memory.
    static PENDING: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Pending>>>> = OnceLock::new();
    let pending = Arc::new(Pending::default());
    let Ok(mut jobs) = PENDING.get_or_init(Mutex::default).lock() else {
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
    if let Err(error) = crate::bounded_io::submit_disk(end, move || {
        work.finish(Space::read_now(&path, Amount::Count(0)).map_err(|error| error.to_string()));
    }) {
        pending.finish(Err(error.to_string()));
    }
    pending
}

pub(crate) fn unusable(reason: &Reason) -> Option<Box<Diagnostic>> {
    let code = match reason {
        Reason::DiskImpossible { .. } => &code::NEVER_FITS,
        Reason::DiskUnknown { .. } => &code::MACHINE_UNREADABLE,
        _ => return None,
    };
    Some(Box::new(Diagnostic::error(
        code,
        crate::view::reason_text(reason),
    )))
}

#[derive(Clone, Debug, Serialize)]
pub struct Space {
    pub path: PathBuf,
    pub filesystem_device: u64,
    pub total: u64,
    pub available: u64,
    pub floor: u64,
}

impl Space {
    pub fn read(path: &Path, floor: Amount) -> io::Result<Option<Self>> {
        let end = disk_deadline();
        let mut space = submit(path, end).wait(end).map_err(io::Error::other)?;
        if let Some(space) = &mut space {
            space.floor = floor.of(space.total);
        }
        Ok(space)
    }

    fn read_now(path: &Path, floor: Amount) -> io::Result<Option<Self>> {
        #[cfg(test)]
        test_probe::before_read(path);
        let probe = existing(path)?;
        if fs::statfs(probe)?.f_type == 0x0102_1994 {
            return Ok(None);
        }
        let stat = fs::statvfs(probe)?;
        let bytes = |blocks: u64| {
            blocks
                .checked_mul(stat.f_frsize)
                .ok_or_else(|| io::Error::other("filesystem capacity overflowed"))
        };
        let total = bytes(stat.f_blocks)?;
        Ok(Some(Self {
            path: path.to_path_buf(),
            filesystem_device: std::fs::metadata(probe)?.dev(),
            total,
            available: bytes(stat.f_bavail)?,
            floor: floor.of(total),
        }))
    }

    fn blocked(self) -> Option<Reason> {
        if self.floor > self.total {
            return Some(Reason::DiskImpossible {
                path: self.path,
                capacity: self.total,
                floor: self.floor,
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

    type Hook = Arc<dyn Fn() + Send + Sync>;
    static HOOK: Mutex<Option<(PathBuf, Hook)>> = Mutex::new(None);

    pub(crate) struct Installed;

    pub(crate) fn install(path: PathBuf, hook: impl Fn() + Send + Sync + 'static) -> Installed {
        let old = HOOK.lock().expect("hook").replace((path, Arc::new(hook)));
        assert!(old.is_none(), "one disk probe fixture");
        Installed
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
            .filter(|(wanted, _)| wanted == path)
            .map(|(_, hook)| hook.clone());
        if let Some(hook) = hook {
            hook();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_threshold_is_inclusive() {
        let path = Path::new("/out");
        let at = Space {
            path: path.into(),
            filesystem_device: 1,
            total: 100,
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
