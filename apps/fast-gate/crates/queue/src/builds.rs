//! Owned native build targets under the queue's machine-wide RAM budget.

mod budget;
#[cfg(test)]
mod compatibility_tests;
mod disk;
#[cfg(test)]
mod eviction_tests;
mod journal;
pub mod prune;
mod reclaim;
pub mod seed;
pub mod sweep;
mod tree;

pub use budget::Budget;
pub(crate) use reclaim::idle_for_admission;
pub(crate) use tree::clear as clear_owned_output;

use crate::Lease;
use crate::bounded_io::{self, MonotonicDeadline};
use crate::model::{Registration, boot_ms, now_ms};
use crate::store::{Admission, Liveness, Store};
use fast_gate_home::ProjectId;
use rustix::fs::FlockOperation;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// Older binaries may evict without checking Cargo's locks. Give them a different catalogue,
// and never import their ownership records or credit their evictions to this cache.
const NAME: &str = "ram-builds-v2";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Identity {
    dev: u64,
    ino: u64,
}

impl Identity {
    fn of(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct Entry {
    boot: String,
    checkout: PathBuf,
    checkout_identity: Identity,
    payload: Identity,
    owner: Option<Registration>,
    slice: Option<PathBuf>,
    retained: u64,
    growth: u64,
    used_at: u64,
    #[serde(default)]
    measured: Option<Measurement>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Measurement {
    when: u64,
    retained: u64,
    peak: u64,
}

pub struct Cache {
    dir: PathBuf,
    boot: String,
    _pin: disk::CachePin,
}

impl Cache {
    pub fn directory(&self) -> &Path {
        &self.dir
    }

    /// The cache's writers retired successfully. Keep the owner proof until the enclosing
    /// lease retires and record the combined build-and-test high-water mark.
    pub fn complete(&self) -> io::Result<()> {
        let bucket = self
            .dir
            .parent()
            .ok_or_else(|| io::Error::other("missing cache parent"))?;
        let mut entry = disk::entry(bucket, &self.boot)?;
        let scope = entry
            .slice
            .as_ref()
            .ok_or_else(|| io::Error::other("missing cache writer slice"))?;
        let peak = fs::read_to_string(scope.join("memory.peak"))?
            .trim()
            .parse::<u64>()
            .map_err(io::Error::other)?;
        let retained = disk::allocated(&self.dir, entry.payload)?;
        if peak == 0 || retained == 0 {
            return Err(io::Error::other(
                "the cache's retained and peak measurement was incomplete",
            ));
        }
        entry.used_at = now_ms();
        entry.measured = Some(Measurement {
            when: entry.used_at,
            retained,
            peak,
        });
        disk::save(bucket, &entry)?;
        prune::remember(bucket, &self.dir)
    }
}

enum State {
    Active(u64),
    Idle(u64),
}

impl Lease {
    /// Open an isolated cache while this lease still owns all the producer cgroups.
    pub fn ram_builds(&self, budget: u64, deadline: MonotonicDeadline) -> Result<Cache, String> {
        let deadline = self.record().ticket.deadline_tick.map_or(deadline, |tick| {
            let left = Duration::from_millis(tick.saturating_sub(boot_ms()));
            deadline.min(MonotonicDeadline::after(left).expect("valid job deadline"))
        });
        let deadline = deadline.min(cache_cutoff());
        bounded_io::within_cutoff(Some(deadline), || self.claim_ram_builds(budget, deadline))
    }

    fn claim_ram_builds(&self, budget: u64, deadline: MonotonicDeadline) -> Result<Cache, String> {
        use crate::machine::cgroup;
        // Retained pages can outlive the run's own cgroup. Until they can be kept
        // under a persistent no-swap parent, require the host to have no active swap.
        if !bounded_io::text(Path::new("/proc/swaps")).is_ok_and(|list| {
            list.lines()
                .next()
                .is_some_and(|header| header.starts_with("Filename"))
                && list.lines().skip(1).all(|line| line.trim().is_empty())
        }) {
            return Err("the retained cache could use host swap".into());
        }
        let registration = self.record().ticket.registration();
        let slice = self
            .enclosing_slice()
            .map_err(|d| d.cause)?
            .ok_or("the build has no verified memory slice")?;
        let memory = cgroup::memory(&slice).map_err(|d| d.cause)?;
        if memory.is_none_or(|m| m.max == 0 || m.max > self.memory())
            || !bounded_io::text(&slice.join("memory.swap.max")).is_ok_and(|v| v.trim() == "0")
        {
            return Err("the build's slice does not prove a bounded no-swap grant".into());
        }
        let watch = crate::launch::Watch::for_lease(self.record());
        let admission = self.cache_admission(&watch).map_err(|d| d.cause)?;
        let checkout = self.record().ticket.who.worktree.clone();
        let growth = self.memory();
        let store = self.store.clone();
        claim_before(
            admission,
            deadline,
            store,
            budget,
            growth,
            checkout,
            Some((registration, slice)),
        )
        .map_err(|e| format!("RAM cache placement could not be proved: {e}"))
    }

    /// Cache placement is optional. Observe resources once, leaving waits to producer startup.
    pub(crate) fn cache_admission(
        &self,
        watch: &crate::launch::Watch,
    ) -> fast_gate_diag::Result<Admission> {
        use crate::bounded_io;
        let deadline = Some(Instant::now() + bounded_io::READ_TIMEOUT);
        bounded_io::within(deadline, || {
            let registration = self.record().ticket.registration();
            let disk = self.store.disk_observation(&registration)?;
            let admission = self.store.admission_for_start(deadline)?;
            self.store.registered_launch(&registration)?;
            self.store
                .resources_allow_start(&registration, watch, &disk, self.is_inherited())?;
            crate::launch::check_time(deadline, None)?;
            Ok(admission)
        })
    }
}

fn cache_cutoff() -> MonotonicDeadline {
    bounded_io::effective_cutoff(
        MonotonicDeadline::after(bounded_io::READ_TIMEOUT).expect("valid cache window"),
    )
}

fn check_deadline() -> io::Result<()> {
    bounded_io::call_cutoff().map_or(Ok(()), |end| end.time_left().map(|_| ()))
}

fn claim_before(
    admission: Admission,
    deadline: MonotonicDeadline,
    store: Store,
    budget: u64,
    growth: u64,
    checkout: PathBuf,
    owner: Option<(Registration, PathBuf)>,
) -> io::Result<Cache> {
    // The live lease already reserved the full producer grant under admission.
    admission.release()?;
    #[cfg(test)]
    let stall = disk::take_eviction_stall();
    bounded_io::cache_before(deadline, move || {
        #[cfg(test)]
        let _stall = disk::install_eviction_stall(stall);
        let (checkout, identity) = resolve_checkout(&checkout)?;
        claim_catalogue(&store, budget, growth, checkout, identity, owner)
    })
}

fn resolve_checkout(path: &Path) -> io::Result<(PathBuf, Identity)> {
    let checkout = path.canonicalize()?;
    let identity = Identity::of(&checkout.metadata()?);
    Ok((checkout, identity))
}

#[cfg(test)]
fn claim(
    store: &Store,
    budget: u64,
    growth: u64,
    checkout: &Path,
    owner: Option<(Registration, PathBuf)>,
) -> io::Result<Cache> {
    let (checkout, identity) = resolve_checkout(checkout)?;
    claim_catalogue(store, budget, growth, checkout, identity, owner)
}

fn claim_catalogue(
    store: &Store,
    budget: u64,
    growth: u64,
    checkout: PathBuf,
    checkout_identity: Identity,
    owner: Option<(Registration, PathBuf)>,
) -> io::Result<Cache> {
    if budget == 0 {
        return Err(io::Error::other("no machine RAM build budget is set"));
    }
    if growth > budget {
        return Err(io::Error::other(
            "the lease's growth does not fit the RAM build budget",
        ));
    }
    let boot = crate::store::boot_id().map_err(|fault| diagnostic(*fault))?;
    let root = disk::root(store)?;
    // Cache growth and retained bytes share this transaction across projects. It never holds
    // the machine admission lock while sizing or unlinking a target.
    let _catalogue = disk::lock_catalogue(&root)?;
    let key = ProjectId::from_git_common_dir(&checkout).folder_name();
    let bucket = root.join(&key);
    let CacheScan {
        mut used,
        pending,
        mut evict,
        ours,
    } = scan_caches(store, &root, boot, &key, &checkout, checkout_identity)?;
    evict.sort_by_key(|(when, path, _, _)| (*when, path.clone()));
    for (_, path, entry, size) in evict {
        if fits(&root, used, pending, growth, budget)? {
            break;
        }
        match disk::pin(&path).and_then(|pin| disk::evict(&path, &entry, pin)) {
            Ok(()) => used = used.saturating_sub(size),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    if !fits(&root, used, pending, growth, budget)? {
        return Err(io::Error::other(
            "the RAM build budget or tmpfs has no room",
        ));
    }
    let (mut entry, retained, pin) = match ours {
        Some((entry, retained)) => (entry, retained, disk::pin(&bucket)?),
        None => disk::create(&bucket, checkout, checkout_identity, boot)?,
    };
    (entry.owner, entry.slice) = owner.unzip();
    entry.retained = retained;
    entry.growth = growth;
    entry.used_at = now_ms();
    check_deadline()?;
    disk::save(&bucket, &entry)?;
    Ok(Cache {
        dir: bucket.join(disk::PAYLOAD),
        boot: boot.to_owned(),
        _pin: pin,
    })
}

struct CacheScan {
    used: u64,
    pending: u64,
    evict: Vec<(u64, PathBuf, Entry, u64)>,
    ours: Option<(Entry, u64)>,
}

fn scan_caches(
    store: &Store,
    root: &Path,
    boot: &str,
    key: &str,
    checkout: &Path,
    checkout_identity: Identity,
) -> io::Result<CacheScan> {
    let mut used = 0_u64;
    let mut pending = 0_u64;
    let mut evict = Vec::new();
    let mut ours = None;
    for item in root.read_dir()? {
        check_deadline()?;
        let item = item?;
        let path = item.path();
        if journal::pending(&path) {
            let _ = journal::recover(store, &path, boot);
            used = sum(used, disk::quarantined(&path)?)?;
            continue;
        }
        let entry = match disk::entry(&path, boot) {
            Ok(entry) => entry,
            Err(error) if item.file_name() == key => return Err(error),
            Err(_) => {
                used = sum(used, disk::quarantined(&path)?)?;
                continue;
            }
        };
        let state = state(store, &path, &entry)?;
        match (item.file_name() == key, state) {
            (true, State::Active(_)) => {
                return Err(io::Error::other(
                    "this checkout's RAM target is still pinned",
                ));
            }
            (true, State::Idle(size)) => {
                if entry.checkout.as_path() != checkout
                    || entry.checkout_identity != checkout_identity
                {
                    return Err(io::Error::other(
                        "the claimed checkout was moved or replaced",
                    ));
                }
                used = sum(used, size)?;
                ours = Some((entry, size));
            }
            (false, State::Idle(size)) => {
                used = sum(used, size)?;
                evict.push((entry.used_at, path, entry, size));
            }
            (false, State::Active(size)) => {
                used = sum(used, size)?;
                pending = sum(pending, entry.growth)?;
            }
        }
    }
    Ok(CacheScan {
        used,
        pending,
        evict,
        ours,
    })
}

/// A verified checkout's retained bytes and any extra room held for an active writer.
#[derive(Debug, Serialize)]
pub struct Holding {
    pub checkout: PathBuf,
    pub retained_bytes: u64,
    pub reserved_growth_bytes: u64,
}

/// Read-only inventory for doctor and its budget proposal.
#[derive(Debug, Default)]
pub struct Inventory {
    pub occupied_bytes: u64,
    pub checkouts: Vec<Holding>,
    pub tmpfs_free_bytes: u64,
    pub recent_retained_bytes: Option<u64>,
    pub recent_peak_bytes: Option<u64>,
}

const RECENT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

pub fn inventory(store: Option<&Store>) -> io::Result<Inventory> {
    let root = store.map_or(PathBuf::from("/tmp"), disk::path);
    let parent = if root.is_dir() {
        &root
    } else {
        root.parent().unwrap_or(Path::new("/tmp"))
    };
    let mut view = Inventory {
        tmpfs_free_bytes: disk::free_tmpfs(parent)?,
        ..Inventory::default()
    };
    let Some(store) = store else { return Ok(view) };
    if !disk::exists(&root)? {
        return Ok(view);
    }
    let boot = crate::store::boot_id().map_err(|fault| diagnostic(*fault))?;
    let mut outstanding = 0_u64;
    for item in root.read_dir()? {
        let path = item?.path();
        let entry = match disk::entry(&path, boot) {
            Ok(entry) => entry,
            Err(_) => {
                view.occupied_bytes = sum(view.occupied_bytes, disk::quarantined(&path)?)?;
                continue;
            }
        };
        let (retained_bytes, reserved_growth_bytes) = match state(store, &path, &entry)? {
            State::Active(_) => (entry.retained, entry.growth),
            State::Idle(actual) => (actual, 0),
        };
        outstanding = sum(outstanding, reserved_growth_bytes)?;
        view.occupied_bytes = sum(view.occupied_bytes, retained_bytes)?;
        view.checkouts.push(Holding {
            checkout: entry.checkout,
            retained_bytes,
            reserved_growth_bytes,
        });
        if let Some(sample) = entry.measured
            && now_ms()
                .checked_sub(sample.when)
                .is_some_and(|age| age <= RECENT_MS)
        {
            view.recent_retained_bytes = view.recent_retained_bytes.max(Some(sample.retained));
            view.recent_peak_bytes = view.recent_peak_bytes.max(Some(sample.peak));
        }
    }
    view.checkouts
        .sort_unstable_by(|a, b| a.checkout.cmp(&b.checkout));
    view.tmpfs_free_bytes = view.tmpfs_free_bytes.saturating_sub(outstanding);
    Ok(view)
}

/// The RAM left by the same reserve, pressure and live leases used for regular admission.
pub fn memory_room(
    store: Option<&Store>,
    limits: crate::Limits,
    machine: &crate::machine::Machine,
) -> fast_gate_diag::Result<u64> {
    let scan = store.map(Store::scan).transpose()?.unwrap_or_default();
    if !scan.damaged.is_empty() {
        return Ok(0);
    }
    let budget = limits.budget(machine)?.strictest(
        scan.leases
            .iter()
            .filter_map(|live| live.lease.kept.as_ref()),
    );
    Ok(crate::schedule::build_memory_room(
        &budget,
        machine,
        &scan.leases,
    ))
}

fn diagnostic(d: fast_gate_diag::Diagnostic) -> io::Error {
    io::Error::other(d.cause)
}

fn sum(left: u64, right: u64) -> io::Result<u64> {
    left.checked_add(right)
        .ok_or_else(|| io::Error::other("RAM build usage overflowed"))
}

fn fits(root: &Path, used: u64, pending: u64, growth: u64, budget: u64) -> io::Result<bool> {
    Ok(sum(used, growth)? <= budget && sum(pending, growth)? <= disk::free(root)?)
}

fn state(store: &Store, path: &Path, entry: &Entry) -> io::Result<State> {
    let lock = disk::pin(path);
    let exclusive = match lock {
        Ok(lock) => lock,
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            return Ok(State::Active(sum(entry.retained, entry.growth)?));
        }
        Err(e) => return Err(e),
    };
    let state = if writer_retired(store, entry) {
        State::Idle(disk::allocated(&path.join(disk::PAYLOAD), entry.payload)?)
    } else {
        State::Active(sum(entry.retained, entry.growth)?)
    };
    drop(exclusive);
    Ok(state)
}

fn writer_retired(store: &Store, entry: &Entry) -> bool {
    let Some(owner) = &entry.owner else {
        return entry.slice.is_none();
    };
    if !matches!(
        store.lease_liveness(&store.lease_path(&owner.run)),
        Liveness::Dead | Liveness::Gone
    ) {
        return false;
    }
    let Some(slice) = &entry.slice else {
        return false;
    };
    slice.starts_with("/sys/fs/cgroup") && crate::store::populated(slice) == Ok(false)
}

#[cfg(test)]
pub(crate) fn fixture_tmpfs() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/dev/shm")
        .expect("private tmpfs")
}

#[cfg(test)]
pub(crate) fn fixture_cache(store: &Store, checkout: &Path) -> Cache {
    claim(store, 1 << 20, 1 << 19, checkout, None).expect("private RAM fixture")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_activated_tmpfs_queue_still_charges_the_legacy_catalogue() {
        let temp = fixture_tmpfs();
        let v1 = Store::at(&temp.path().join("queue")).unwrap();
        let old = temp.path().join("old");
        let new = temp.path().join("new");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&new).unwrap();
        let legacy = claim(&v1, 16384, 8192, &old, None).unwrap();
        let artifact = legacy.dir.join("retained");
        fs::write(&artifact, [1; 8192]).unwrap();
        let v2 = v1.activate_jobs().unwrap().store().unwrap();
        let refused = claim(&v2, 12288, 8192, &new, None).err().unwrap();
        assert!(refused.to_string().contains("budget"), "{refused}");
        assert!(artifact.is_file());
        drop(legacy);
        let replacement = claim(&v2, 12288, 8192, &new, None).unwrap();
        assert!(replacement.dir.is_dir());
        assert!(
            !artifact.exists(),
            "the v1 bytes were evicted before the new claim"
        );
    }

    #[test]
    fn unconfigured_or_overbooked_caches_do_not_displace_pinned_targets() {
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::create_dir(&a).expect("first checkout");
        fs::create_dir(&b).expect("second checkout");
        assert!(claim(&store, 0, 8192, &a, None).is_err());
        assert!(!store.root().join(NAME).exists());
        let live = claim(&store, 16384, 12288, &a, None).expect("bounded cache");
        let artifact = live.dir.join("current");
        fs::write(&artifact, [0u8; 8192]).expect("artifact");
        assert!(claim(&store, 16384, 8192, &b, None).is_err());
        assert!(artifact.is_file());
        let path = live.dir.clone();
        drop(live);
        let warm = claim(&store, 16384, 4096, &a, None).expect("warm reuse");
        assert_eq!(warm.dir, path);
        assert!(artifact.is_file());
        drop(warm);
        let after = claim(&store, 12288, 8192, &b, None).expect("can evict idle A");
        assert!(after.dir.is_dir());
        assert!(!artifact.exists());
    }

    #[test]
    fn a_shared_budget_evicts_the_oldest_retained_checkout_first() {
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("shared store");
        let boot = crate::store::boot_id().expect("boot");
        let seed = |name, used_at| {
            let checkout = temp.path().join(name);
            fs::create_dir(&checkout).expect("checkout");
            let cache = claim(&store, 8192, 4096, &checkout, None).expect("cache");
            let bucket = cache.dir.parent().expect("cache bucket");
            let mut entry = disk::entry(bucket, boot).expect("cache entry");
            entry.used_at = used_at;
            disk::save(bucket, &entry).expect("record last use");
            fs::write(cache.dir.join("artifact"), [1; 4096]).expect("retained output");
            cache.dir.clone()
        };
        let recent = seed("recent", 2);
        let oldest = seed("oldest", 1);
        let next = temp.path().join("next");
        fs::create_dir(&next).expect("next checkout");
        let admitted =
            claim(&store, 8192, 4096, &next, None).expect("one idle eviction makes room");
        assert!(!oldest.exists());
        assert!(recent.join("artifact").is_file());

        let view = inventory(Some(&store)).expect("inventory");
        let [active, idle] = view.checkouts.as_slice() else {
            panic!("expected one active and one idle cache: {view:?}");
        };
        assert_eq!(
            (active.checkout.as_path(), active.reserved_growth_bytes),
            (next.as_path(), 4096)
        );
        assert_eq!((idle.retained_bytes, idle.reserved_growth_bytes), (4096, 0));
        assert_eq!(view.occupied_bytes, 4096);
        assert!(admitted.dir.is_dir());
    }

    #[test]
    fn interrupted_create_and_retire_keep_other_checkouts_available() {
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("queue");
        let retired = temp.path().join("retired");
        let fresh = temp.path().join("fresh");
        fs::create_dir(&retired).expect("old checkout");
        fs::create_dir(&fresh).expect("new checkout");
        let cache = fixture_cache(&store, &retired);
        let payload = cache.dir.clone();
        let old = payload.parent().expect("bucket");
        let catalog = old.parent().expect("catalog");
        let partial =
            journal::create_stage(&catalog.join("incomplete")).expect("unpublished stage");
        let unknown = partial.join("unclaimed");
        fs::write(&unknown, [1; 8192]).expect("retain ambiguous files");
        drop(cache);

        let boot = crate::store::boot_id().expect("boot");
        let claim = disk::entry(old, boot).expect("ready record");
        let pin = disk::pin(old).expect("retirement pin");
        let mut bucket = tree::Bucket::open(old).expect("pinned bucket");
        let name = journal::retirement_name(old).expect("retirement name");
        let tombstone = catalog.join(&name);
        bucket
            .rename(std::ffi::OsStr::new(&name))
            .expect("begin retirement");
        tree::Target::open(&bucket, claim.payload)
            .expect("payload")
            .remove(&bucket)
            .expect("interrupted after deleting the target");
        drop(pin);

        let view = inventory(Some(&store)).expect("read-only inventory");
        assert!(view.occupied_bytes >= 8192, "unproven stage is charged");
        assert!(tombstone.is_dir());
        let next = fixture_cache(&store, &fresh);
        assert!(next.directory().is_dir(), "an unrelated checkout can build");
        assert!(!tombstone.exists(), "the proven retirement was resumed");
        assert!(unknown.is_file(), "the unproven stage was not removed");
    }

    #[test]
    fn eviction_and_prune_refuse_a_nested_mount_before_removing_artifacts() {
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("queue");
        let cache = claim(&store, 1 << 20, 1 << 19, temp.path(), None).expect("cache");
        let payload = cache.dir.clone();
        let bucket = payload.parent().expect("bucket");
        let profile = payload.join("namespace/debug");
        let previous = profile.join("incremental/sample/s-a-1-c");
        let latest = profile.join("incremental/sample/s-b-2-d");
        let mount = latest.join("mounted");
        for dir in [&previous, &latest, &mount] {
            fs::create_dir_all(dir).expect("build directory");
            fs::write(dir.join("dep-graph.bin"), [1; 4096]).expect("artifact");
            fs::write(dir.join("work-products.bin"), []).expect("work products");
        }
        let sessions = previous.parent().expect("sessions");
        fs::write(sessions.join("s-a-1.lock"), []).expect("previous lock");
        fs::write(sessions.join("s-b-2.lock"), []).expect("current lock");
        let next = temp.path().join("another-checkout");
        fs::create_dir(&next).expect("next checkout");
        drop(cache);
        let boot = crate::store::boot_id().expect("boot");
        let entry = disk::entry(bucket, boot).expect("owned cache");
        // Simulate the kernel's same-device bind-mount rejection without making a mount.
        tree::with_mount_boundary(Path::new("mounted"), || {
            let refusal = claim(&store, 8192, 4096, &next, None)
                .err()
                .expect("no RAM placement when a retained target cannot be reclaimed");
            assert_eq!(
                refusal.raw_os_error(),
                Some(rustix::io::Errno::XDEV.raw_os_error())
            );
            let pin = disk::pin(bucket).expect("pin");
            let error = disk::evict(bucket, &entry, pin).expect_err("refuse mounted target");
            assert_eq!(
                error.raw_os_error(),
                Some(rustix::io::Errno::XDEV.raw_os_error())
            );
            let result = prune::run(Some(&store)).expect("report the kept cache");
            assert_eq!(result.removed_sessions, 0);
            assert_eq!(result.kept.len(), 1);
        });
        assert!(previous.join("dep-graph.bin").is_file());
        assert!(mount.join("dep-graph.bin").is_file());
        let result = prune::run(Some(&store)).expect("prune when the boundary is gone");
        assert_eq!(result.removed_sessions, 1, "{result:?}");
        assert!(!previous.exists());
    }

    #[test]
    fn a_replaced_payload_or_a_bad_boot_claim_is_never_evicted() {
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let cache = claim(&store, 16384, 4096, temp.path(), None).expect("cache");
        let payload = cache.dir.clone();
        let root = payload.parent().expect("cache parent");
        assert!(disk::entry(root, "another boot").is_err());
        drop(cache);
        let old = root.join("old");
        fs::rename(&payload, old).expect("simulate an unrelated replacement");
        fs::create_dir(&payload).expect("replacement");
        assert!(claim(&store, 16384, 4096, temp.path(), None).is_err());
        assert!(payload.exists());
    }
}
