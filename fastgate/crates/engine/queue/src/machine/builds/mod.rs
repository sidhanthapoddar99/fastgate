//! Owned native build targets under the queue's machine-wide RAM budget.

mod budget;
mod disk;
#[cfg(test)]
mod eviction_tests;
mod journal;
#[cfg(test)]
mod lru_tests;
mod reclaim;
mod tree;

pub use budget::{Budget, Holding, Inventory};

/// Why this platform offers no RAM build cache; `None` where it may offer one.
pub const NOT_OFFERED: Option<&str> = None;
pub(crate) use reclaim::{idle_bytes, idle_for_admission};

use crate::Lease;
use crate::store::{Admission, Liveness, Store};
use fastgate_base::bounded_io;
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::time::now_ms;
use fastgate_schedule::model::Registration;
use fastgate_store::ProjectId;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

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
    /// What the payload held when a look after its writer's retirement measured it. Nothing
    /// writes to an idle folder, so the size stands until the next claim forgets it.
    #[serde(default)]
    idle: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Measurement {
    when: u64,
    retained: u64,
    peak: u64,
}

/// A first build's folder, as long as no build of the checkout was measured: what the queue
/// gives one Rust target before it knows better.
const FIRST_BUILD: u64 = 4 << 30;
/// The least a later build is expected to add.
const EDIT: u64 = 256 << 20;
/// How long the end of a run may take to measure its folder and to make the budget hold again.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(30);

pub struct Cache {
    store: Store,
    dir: PathBuf,
    boot: String,
    budget: u64,
    growth: u64,
    grant: u64,
    retained: u64,
    _pin: disk::CachePin,
}

impl Cache {
    pub fn directory(&self) -> &Path {
        &self.dir
    }

    /// What the builds may add to the folder before they pass what was reserved for them.
    pub fn growth(&self) -> u64 {
        self.growth
    }

    /// A small edit says little about the other units a later one may need. Reserve unused
    /// space for their sessions and a new generation, within the original grant.
    /// Only whole crates fitting our own spare bytes may load. Idle checkouts can make room.
    pub fn reserve_for_load(&mut self, bytes: u64) -> io::Result<()> {
        let left = bytes.saturating_sub(self.retained);
        let wanted = left
            .saturating_mul(2)
            .min(self.grant)
            .min(self.budget.saturating_sub(self.retained));
        if wanted > self.growth {
            bounded_io::within_cutoff(Some(cache_cutoff()), || self.extend(wanted))?;
        }
        Ok(())
    }

    fn pinned_claim(&self) -> io::Result<(&Path, Entry)> {
        let bucket = self
            .dir
            .parent()
            .ok_or_else(|| io::Error::other("missing cache parent"))?;
        let pinned = tree::Bucket::open(bucket)?;
        disk::verify_pin(&pinned, &self._pin)?;
        let entry = disk::entry_at(&pinned, bucket, &self.boot)?;
        if entry.growth != self.growth || entry.retained != self.retained {
            return Err(io::Error::other("the cache claim changed before loading"));
        }
        Ok((bucket, entry))
    }

    /// Before starting a writer, release a declined reservation even if the lease
    /// will keep building on disk for a long time.
    pub fn decline(self) -> io::Result<()> {
        let (bucket, mut entry) = self.pinned_claim()?;
        entry.owner = None;
        entry.slice = None;
        entry.growth = 0;
        disk::save(bucket, &entry)
    }

    fn extend(&mut self, wanted: u64) -> io::Result<()> {
        let (bucket, mut entry) = self.pinned_claim()?;
        let root = bucket
            .parent()
            .ok_or_else(|| io::Error::other("missing catalogue"))?;
        let _lock = disk::lock_catalogue(root)?;
        // Both totals already include our live reservation.
        let mut scan = scan_caches(&self.store, root, &self.boot, None)?;
        let removals = scan.room(disk::free(root)?, wanted - self.growth, self.budget)?;
        entry.growth = wanted;
        publish(bucket, &entry, removals)?;
        self.growth = wanted;
        Ok(())
    }

    /// The cache's writers have ended. Keep the owner proof until the enclosing lease retires, and
    /// record the folder's size and the combined build-and-test high-water mark of a run that
    /// `passed`. A folder that outgrew the budget is emptied, and its recorded size sends the
    /// checkout's next builds to disk. Then idle folders make way until the budget holds again.
    pub fn complete(&self, passed: bool) -> io::Result<()> {
        let deadline = MonotonicDeadline::after(SETTLE);
        bounded_io::within_cutoff(deadline, || self.measure(passed))
    }

    fn measure(&self, passed: bool) -> io::Result<()> {
        let bucket = self
            .dir
            .parent()
            .ok_or_else(|| io::Error::other("missing cache parent"))?;
        let mut entry = disk::entry(bucket, &self.boot)?;
        let scope = entry
            .slice
            .as_ref()
            .ok_or_else(|| io::Error::other("missing cache writer slice"))?;
        let peak = crate::machine::cgroup::peak(scope)?;
        let retained = disk::allocated(&self.dir, entry.payload)?;
        if peak == 0 || retained == 0 {
            return Err(io::Error::other(
                "the cache's retained and peak measurement was incomplete",
            ));
        }
        self.settle(bucket, &mut entry, retained, passed.then_some(peak))
    }

    fn settle(
        &self,
        bucket: &Path,
        entry: &mut Entry,
        retained: u64,
        peak: Option<u64>,
    ) -> io::Result<()> {
        let reserved = sum(entry.retained, entry.growth)?;
        entry.used_at = now_ms();
        (entry.retained, entry.growth) = (retained, 0);
        if let Some(peak) = peak {
            entry.measured = Some(Measurement {
                when: entry.used_at,
                retained,
                peak,
            });
        }
        if retained > self.budget || (entry.owner.is_some() && retained > reserved) {
            empty_outgrown(bucket, entry, retained)?;
        } else {
            disk::save(bucket, entry)?;
        }
        // A run must never wait to evict a neighbour for its own optional cache.
        if entry.owner.is_some() {
            return Ok(());
        }
        let catalogue = bucket
            .parent()
            .ok_or_else(|| io::Error::other("missing cache catalogue"))?;
        let _lock = disk::wait_catalogue(catalogue)?;
        let scan = scan_caches(&self.store, catalogue, &self.boot, None)?;
        make_room(scan.used, scan.evict, |used| Ok(used <= self.budget)).map(|_| ())
    }
}

enum State {
    Active(u64),
    Idle(u64),
}

impl Lease {
    /// Open an isolated cache while this lease still owns all the producer cgroups. `grant` is
    /// what the lease can spare for the files.
    pub fn ram_builds(&self, budget: u64, grant: u64) -> Result<Cache, String> {
        let deadline = cache_cutoff();
        bounded_io::within_cutoff(Some(deadline), || {
            self.claim_ram_builds(budget, grant, deadline)
        })
    }

    fn claim_ram_builds(
        &self,
        budget: u64,
        grant: u64,
        deadline: MonotonicDeadline,
    ) -> Result<Cache, String> {
        let registration = self.record().ticket.registration();
        let slice = self
            .enclosing_slice()
            .map_err(|d| d.cause)?
            .ok_or("the build has no verified memory slice")?;
        let record = self.store.registered_launch(&registration);
        let record = record.map_err(|d| d.cause)?;
        record.verify_limit(self.record())?;
        if !never_swapped(Path::new("/proc/swaps"), &slice) {
            return Err(
                "the host has swap, and the kept build files could reach it, because no \
                 lasting slice above the run has MemorySwapMax=0"
                    .into(),
            );
        }
        let watch = crate::launch::Watch::for_lease(self.record());
        let admission = self.cache_admission(&watch).map_err(|d| d.cause)?;
        let checkout = self.record().ticket.who.worktree.clone();
        let store = self.store.clone();
        claim_before(
            admission,
            deadline,
            store,
            budget,
            grant,
            checkout,
            Some((registration, slice)),
        )
        .map_err(|e| format!("RAM cache placement could not be proved: {e}"))
    }

    /// Cache placement is optional. Observe resources once, leaving waits to producer startup.
    pub(crate) fn cache_admission(
        &self,
        watch: &crate::launch::Watch,
    ) -> fastgate_diag::Result<Admission> {
        use fastgate_base::bounded_io;
        let deadline = Some(Instant::now() + bounded_io::READ_TIMEOUT);
        bounded_io::within(deadline, || {
            let registration = self.record().ticket.registration();
            let admission = self.store.try_admission()?;
            self.store.registered_launch(&registration)?;
            self.store
                .resources_allow_start(&registration, watch, self.is_inherited())?;
            crate::launch::check_time(deadline, None)?;
            Ok(admission)
        })
    }
}

/// Whether files that outlive the run's slice can never reach swap. The kernel then charges them
/// to the slices above, and only the user manager and its `app.slice` last as long as it does.
fn never_swapped(swaps: &Path, slice: &Path) -> bool {
    let none = bounded_io::text(swaps).is_ok_and(|list| {
        list.lines()
            .next()
            .is_some_and(|header| header.starts_with("Filename"))
            && list.lines().skip(1).all(|line| line.trim().is_empty())
    });
    let lasting = |dir: &&Path| {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        name == "app.slice" || name.starts_with("user@")
    };
    none || slice
        .ancestors()
        .filter(lasting)
        .any(crate::machine::cgroup::swap_off)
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
    grant: u64,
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
        claim_catalogue(&store, budget, grant, checkout, identity, owner)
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
    grant: u64,
    checkout: &Path,
    owner: Option<(Registration, PathBuf)>,
) -> io::Result<Cache> {
    let (checkout, identity) = resolve_checkout(checkout)?;
    claim_catalogue(store, budget, grant, checkout, identity, owner)
}

fn claim_catalogue(
    store: &Store,
    budget: u64,
    grant: u64,
    checkout: PathBuf,
    checkout_identity: Identity,
    owner: Option<(Registration, PathBuf)>,
) -> io::Result<Cache> {
    if budget == 0 {
        return Err(io::Error::other(
            "`ram.budget` in `~/.fastgate/fastgate.yaml` is not set",
        ));
    }
    let boot = crate::store::boot_id().map_err(|fault| diagnostic(*fault))?;
    let root = disk::root(store)?;
    // Cache growth and retained bytes share this transaction across projects. It never holds
    // the machine admission lock while sizing or unlinking a target.
    let _catalogue = disk::lock_catalogue(&root)?;
    let key = ProjectId::from_git_common_dir(&checkout).folder_name();
    let bucket = root.join(&key);
    let mine = (key.as_str(), checkout.as_path(), checkout_identity);
    let mut scan = scan_caches(store, &root, boot, Some(mine))?;
    if let Some((entry, size)) = &mut scan.ours
        && *size > budget
    {
        // The run that filled it was killed before it could settle.
        let _pin = disk::pin(&bucket)?;
        empty_outgrown(&bucket, entry, *size)?;
    }
    let growth = expected_growth(scan.ours.as_ref(), budget)?.min(grant);
    let removals = if owner.is_some() {
        scan.room(disk::free(&root)?, growth, budget)?
    } else {
        let enough = |used| fits(&root, used, scan.pending, growth, budget);
        if !make_room(scan.used, scan.evict, enough)? {
            return Err(io::Error::other(
                "`ram.budget` or the memory disk has no room",
            ));
        }
        Vec::new()
    };
    let (mut entry, retained, pin) = match scan.ours {
        Some((entry, retained)) => (entry, retained, disk::pin(&bucket)?),
        None => disk::create(&bucket, checkout, checkout_identity, boot)?,
    };
    (entry.owner, entry.slice) = owner.unzip();
    entry.retained = retained;
    entry.growth = growth;
    entry.used_at = now_ms();
    entry.idle = None;
    check_deadline()?;
    publish(&bucket, &entry, removals)?;
    Ok(Cache {
        store: store.clone(),
        dir: bucket.join(disk::PAYLOAD),
        boot: boot.to_owned(),
        budget,
        growth,
        grant,
        retained,
        _pin: pin,
    })
}

/// Empties a folder that holds more than the budget, and keeps its size first, which sends the
/// checkout's next builds to disk.
fn empty_outgrown(bucket: &Path, entry: &mut Entry, retained: u64) -> io::Result<()> {
    let peak = entry.measured.as_ref().map_or(0, |last| last.peak);
    entry.measured = Some(Measurement {
        when: now_ms(),
        retained,
        peak: peak.max(retained),
    });
    entry.idle = None;
    disk::save(bucket, entry)?;
    disk::empty(bucket, entry)?;
    entry.retained = 0;
    disk::save(bucket, entry)
}

/// What the checkout's next builds are expected to add to its folder: they fill it to a quarter
/// more than it ever held, or to a first build's size when none was measured.
fn expected_growth(ours: Option<&(Entry, u64)>, budget: u64) -> io::Result<u64> {
    let size = ours.map_or(0, |(_, size)| *size);
    let measured = ours.and_then(|(entry, _)| entry.measured.as_ref());
    let known = measured.map_or(size, |last| last.retained.max(size));
    if known > budget {
        return Err(io::Error::other(format!(
            "this checkout's builds took {}, more than `ram.budget`",
            fastgate_base::format::bytes(known)
        )));
    }
    let next = known.saturating_add((known / 4).max(EDIT));
    let first = measured.map_or(FIRST_BUILD, |_| 0);
    Ok(next.max(first).min(budget) - size)
}

/// Evicts the idle folders, the oldest first, until `enough` says that the bytes in use leave
/// room, and says whether they do. An empty folder frees nothing and keeps a size worth knowing.
fn make_room(
    mut used: u64,
    mut evict: Vec<(u64, PathBuf, Entry, u64)>,
    enough: impl Fn(u64) -> io::Result<bool>,
) -> io::Result<bool> {
    evict.retain(|(_, _, _, size)| *size > 0);
    evict.sort_by_key(|(when, path, _, _)| (*when, path.clone()));
    for (_, path, entry, size) in evict {
        if enough(used)? {
            return Ok(true);
        }
        match disk::pin(&path).and_then(|pin| disk::evict(&path, &entry, pin)) {
            Ok(()) => used = used.saturating_sub(size),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    enough(used)
}

struct CacheScan {
    used: u64,
    pending: u64,
    evict: Vec<(u64, PathBuf, Entry, u64)>,
    ours: Option<(Entry, u64)>,
}

impl CacheScan {
    /// A rename releases a cache slot, never physical memory. The lease already covers
    /// the writer. Require real free blocks for every outstanding reservation before
    /// choosing idle targets to bring retained files and growth within the budget.
    fn room(&mut self, free: u64, growth: u64, budget: u64) -> io::Result<Vec<disk::Removal>> {
        let no_room = || io::Error::other("`ram.budget` or the memory disk has no room");
        if sum(self.pending, growth)? > free {
            return Err(no_room());
        }
        let mut need = sum(self.used, growth)?.saturating_sub(budget);
        let mut jobs = Vec::new();
        if need > 0 {
            self.evict.sort_by_key(|e| e.0);
            for (_, path, entry, size) in &self.evict {
                if *size == 0 {
                    continue;
                }
                let pin = disk::pin(path).and_then(|p| disk::prepare(path, entry, p));
                match pin {
                    Ok(job) => jobs.push(job),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(e) => return Err(e),
                }
                need = need.saturating_sub(*size);
                if need == 0 {
                    break;
                }
            }
        }
        (need == 0).then_some(jobs).ok_or_else(no_room)
    }
}

fn publish(path: &Path, entry: &Entry, mut jobs: Vec<disk::Removal>) -> io::Result<()> {
    if jobs.is_empty() {
        return disk::save(path, entry);
    }
    let mut moved = 0;
    let mut install = || {
        for job in &mut jobs {
            job.detach()?;
            moved += 1;
        }
        disk::save(path, entry)
    };
    if let Err(e) = install() {
        for job in &mut jobs[..moved] {
            job.restore()?;
        }
        return Err(e);
    }
    // The retirement journal owns anything a failed or interrupted worker leaves.
    #[cfg(test)]
    let stall = disk::take_eviction_stall();
    let _ = std::thread::Builder::new()
        .name("retire-builds".into())
        .spawn(move || {
            #[cfg(test)]
            lru_tests::stall(stall);
            for job in jobs {
                let _ = job.finish();
            }
        });
    Ok(())
}

/// Every folder of the catalogue, with the one of `mine`, a checkout's key, path and identity,
/// apart from the others.
fn scan_caches(
    store: &Store,
    root: &Path,
    boot: &str,
    mine: Option<(&str, &Path, Identity)>,
) -> io::Result<CacheScan> {
    let mut used = 0_u64;
    let mut pending = 0_u64;
    let mut evict = Vec::new();
    let mut ours = None;
    for item in root.read_dir()? {
        check_deadline()?;
        let item = item?;
        let path = item.path();
        let mine = mine.filter(|(key, _, _)| item.file_name() == *key);
        if journal::pending(&path) {
            if let Err(e) = journal::recover(store, &path, boot)
                && e.kind() == io::ErrorKind::WouldBlock
                && journal::retiring(&path, boot).is_some()
            {
                continue;
            }
            used = sum(used, disk::quarantined(&path)?)?;
            continue;
        }
        let mut entry = match disk::entry(&path, boot) {
            Ok(entry) => entry,
            Err(error) if mine.is_some() => return Err(error),
            Err(_) => {
                used = sum(used, disk::quarantined(&path)?)?;
                continue;
            }
        };
        let state = state(store, &path, &mut entry, true)?;
        match (mine, state) {
            (Some(_), State::Active(_)) => {
                return Err(io::Error::other(
                    "this checkout's RAM target is still pinned",
                ));
            }
            (Some((_, checkout, identity)), State::Idle(size)) => {
                if entry.checkout != checkout || entry.checkout_identity != identity {
                    return Err(io::Error::other(
                        "the claimed checkout was moved or replaced",
                    ));
                }
                used = sum(used, size)?;
                ours = Some((entry, size));
            }
            (None, State::Idle(size)) => {
                used = sum(used, size)?;
                evict.push((entry.used_at, path, entry, size));
            }
            (None, State::Active(size)) => {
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

const RECENT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

pub fn inventory(store: Option<&Store>) -> io::Result<Inventory> {
    let root = store.map_or_else(|| fastgate_base::fs::memory::mount().into(), disk::path);
    let parent = if root.is_dir() {
        &root
    } else {
        root.parent().unwrap_or(&root)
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
        if let Some(size) = journal::retiring(&path, boot) {
            view.occupied_bytes = sum(view.occupied_bytes, size)?;
            continue;
        }
        let mut entry = match disk::entry(&path, boot) {
            Ok(entry) => entry,
            Err(_) => {
                view.occupied_bytes = sum(view.occupied_bytes, disk::quarantined(&path)?)?;
                continue;
            }
        };
        let held = state(store, &path, &mut entry, false)?;
        let (retained_bytes, reserved_growth_bytes) = match held {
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
    limits: fastgate_schedule::Limits,
    machine: &fastgate_schedule::model::Machine,
) -> fastgate_diag::Result<u64> {
    let scan = store.map(Store::scan).transpose()?.unwrap_or_default();
    if !scan.damaged.is_empty() {
        return Ok(0);
    }
    let budget = limits.budget(machine)?.strictest(
        scan.leases
            .iter()
            .filter_map(|live| live.lease.kept.as_ref()),
    );
    Ok(fastgate_schedule::schedule::build_memory_room(
        &budget,
        machine,
        &scan.leases,
    ))
}

fn diagnostic(d: fastgate_diag::Diagnostic) -> io::Error {
    io::Error::other(d.cause)
}

fn sum(left: u64, right: u64) -> io::Result<u64> {
    left.checked_add(right)
        .ok_or_else(|| io::Error::other("RAM build usage overflowed"))
}

fn fits(root: &Path, used: u64, pending: u64, growth: u64, budget: u64) -> io::Result<bool> {
    Ok(sum(used, growth)? <= budget && sum(pending, growth)? <= disk::free(root)?)
}

/// Whether the folder at `path` has a live writer, and what it holds or may come to hold. `keep`
/// lets a caller that holds the catalogue lock record an idle folder's size.
fn state(store: &Store, path: &Path, entry: &mut Entry, keep: bool) -> io::Result<State> {
    let lock = disk::pin(path);
    let exclusive = match lock {
        Ok(lock) => lock,
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            return Ok(State::Active(sum(entry.retained, entry.growth)?));
        }
        Err(e) => return Err(e),
    };
    let state = if writer_retired(store, entry) {
        State::Idle(idle_size(path, entry, keep)?)
    } else {
        State::Active(sum(entry.retained, entry.growth)?)
    };
    drop(exclusive);
    Ok(state)
}

/// What an idle folder holds. Its writer has retired and every later writer claims it first, which
/// forgets the size, so a size measured now stands. `keep` saves it in the record under the pin the
/// caller holds. A record that fails to save costs one more walk.
fn idle_size(path: &Path, entry: &mut Entry, keep: bool) -> io::Result<u64> {
    if let Some(size) = entry.idle {
        return Ok(size);
    }
    let size = disk::allocated(&path.join(disk::PAYLOAD), entry.payload)?;
    if keep {
        entry.idle = Some(size);
        let _ = disk::save(path, entry);
    }
    Ok(size)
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
    slice.starts_with(crate::machine::units::systemd::cgroup::ROOT)
        && crate::machine::units::systemd::lease::presence::populated(slice) == Ok(false)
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
pub(crate) fn fixture_idle(store: &Store, checkout: &Path, bytes: usize) -> PathBuf {
    tests::end_with(store, fixture_cache(store, checkout), bytes).join("target/artifact")
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Writes `bytes` to the folder and ends the run that holds it.
    pub(super) fn end_with(store: &Store, cache: Cache, bytes: usize) -> PathBuf {
        fs::write(cache.dir.join("artifact"), vec![1; bytes]).expect("build output");
        let bucket = cache.dir.parent().expect("bucket").to_owned();
        let mut entry = disk::entry(&bucket, &cache.boot).expect("entry");
        let retained = disk::allocated(&cache.dir, entry.payload).expect("size");
        cache
            .settle(&bucket, &mut entry, retained, Some(1))
            .expect("settled");
        assert!(store.root().exists());
        bucket
    }

    #[test]
    fn a_grant_above_the_budget_reserves_only_what_the_folder_is_expected_to_take() {
        const MIB: u64 = 1 << 20;
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let (budget, grant) = (1024 * MIB, 64 << 30);
        let first = claim(&store, budget, grant, temp.path(), None).expect("a large lease fits");
        assert_eq!(first.growth, budget, "a first build may fill the budget");
        end_with(&store, first, 4 << 20);
        let next = claim(&store, budget, grant, temp.path(), None).expect("a warm folder fits");
        assert_eq!(next.growth, EDIT, "a later build adds an edit");
        let other = temp.path().join("other");
        fs::create_dir(&other).expect("second checkout");
        let beside = claim(&store, budget, 512 * MIB, &other, None);
        assert!(beside.is_ok(), "the rest of the budget serves another run");
    }

    #[test]
    fn a_leaf_edit_does_not_limit_the_next_load_to_one_edits_growth() {
        const MIB: u64 = 1 << 20;
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).unwrap();
        let first = claim(&store, 1024 * MIB, 512 * MIB, temp.path(), None).unwrap();
        end_with(&store, first, 4 << 20);
        let other = temp.path().join("other");
        fs::create_dir(&other).unwrap();
        let held = claim(&store, 1024 * MIB, 600 * MIB, &other, None).unwrap();
        let mut active = claim(&store, 1024 * MIB, 512 * MIB, temp.path(), None).unwrap();
        assert!(active.reserve_for_load(260 * MIB).is_err());
        assert_eq!(active.growth(), EDIT, "a partial reservation is not useful");
        drop(held);
        let busy = disk::lock_catalogue(&disk::root(&store).unwrap()).unwrap();
        assert!(active.reserve_for_load(260 * MIB).is_err());
        drop(busy);
        active.reserve_for_load(800 * MIB).unwrap();
        assert_eq!(active.growth(), 512 * MIB, "never exceed this grant");
        let entry = disk::entry(active.directory().parent().unwrap(), &active.boot).unwrap();
        assert_eq!(entry.growth, active.growth());
    }

    #[test]
    fn an_optional_load_can_retire_an_idle_checkout() {
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).unwrap();
        let first = claim(&store, 8192, 8192, temp.path(), None).unwrap();
        let dir = end_with(&store, first, 4096);
        let peer = temp.path().join("other");
        fs::create_dir(&peer).unwrap();
        let job = Registration {
            run: fastgate_base::RunId::new("optional-load").unwrap(),
            seq: 1,
            ledger_root: None,
        };
        let owner = Some((job, peer.clone()));
        let cache = claim(&store, 8192, 8192, &peer, owner).unwrap();
        assert!(!dir.exists());
        cache.decline().unwrap();
    }

    #[test]
    fn a_folder_that_outgrew_the_budget_is_emptied_and_its_checkout_builds_on_disk() {
        let temp = fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let idle = temp.path().join("idle");
        fs::create_dir(&idle).expect("idle checkout");
        let kept = claim(&store, 65536, 4096, &idle, None).expect("idle cache");
        let kept = end_with(&store, kept, 40960);
        let cache = claim(&store, 65536, 4096, temp.path(), None).expect("cache");
        let bucket = end_with(&store, cache, 49152);
        assert!(!kept.exists(), "the idle folder made way for the budget");
        assert!(bucket.join("target/artifact").exists());

        let cache = claim(&store, 65536, 4096, temp.path(), None).expect("warm cache");
        let bucket = end_with(&store, cache, 131072);
        assert!(!bucket.join("target/artifact").exists());
        let refused = claim(&store, 65536, 4096, temp.path(), None).err();
        let why = refused.expect("its builds do not fit").to_string();
        assert!(why.contains("more than `ram.budget`"), "{why}");
        assert!(claim(&store, 1 << 20, 4096, temp.path(), None).is_ok());
    }

    #[test]
    fn host_swap_is_harmless_only_under_a_lasting_slice_that_forbids_it() {
        let temp = tempfile::tempdir().expect("cgroup fixture");
        let swaps = temp.path().join("swaps");
        let app = temp.path().join("user@1000.service/app.slice");
        let run = app.join("app-caller.slice/app-caller-run.slice");
        fs::create_dir_all(&run).expect("slices");
        let limit = |dir: &Path, value| {
            fs::write(dir.join("memory.swap.max"), value).expect("swap limit");
        };
        assert!(
            !never_swapped(&swaps, &run),
            "an unread list proves nothing"
        );
        fs::write(&swaps, "Filename Type Size Used Priority\n").expect("no swap");
        assert!(never_swapped(&swaps, &run));
        fs::write(
            &swaps,
            "Filename Type Size Used Priority\n/swap file 8 0 -2\n",
        )
        .expect("swap");
        limit(&run, "0");
        limit(run.parent().expect("the caller's slice"), "0");
        limit(&app, "max");
        assert!(!never_swapped(&swaps, &run), "both end before the files do");
        limit(&app, "0");
        assert!(never_swapped(&swaps, &run));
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
    fn eviction_refuses_a_nested_mount_before_removing_artifacts() {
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
        });
        assert!(previous.join("dep-graph.bin").is_file());
        assert!(mount.join("dep-graph.bin").is_file());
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
