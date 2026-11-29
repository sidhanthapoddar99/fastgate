//! Owned native build targets under the queue's machine-wide RAM budget.

mod disk;

use crate::Lease;
use crate::model::{Registration, now_ms};
use crate::store::{Liveness, Store};
use fast_gate_home::ProjectId;
use rustix::fs::FlockOperation;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const NAME: &str = "ram-builds-v1";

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
}

pub struct Cache {
    dir: PathBuf,
    _pin: File,
}

impl Cache {
    pub fn directory(&self) -> &Path {
        &self.dir
    }
}

enum State {
    Active(u64),
    Idle(u64),
}

impl Lease {
    /// Open an isolated cache while this lease still owns all the producer cgroups.
    pub fn ram_builds(&self, budget: u64) -> Result<Cache, String> {
        use crate::machine::cgroup;
        // Retained pages can outlive the run's own cgroup. Until they can be kept
        // under a persistent no-swap parent, require the host to have no active swap.
        if !fs::read_to_string("/proc/swaps").is_ok_and(|list| {
            list.lines()
                .next()
                .is_some_and(|header| header.starts_with("Filename"))
                && list.lines().skip(1).all(|line| line.trim().is_empty())
        }) {
            return Err("the retained cache could use host swap".into());
        }
        let registration = self.record().ticket.registration();
        (self.work_check())(None).map_err(|d| d.cause)?;
        let slice = self
            .enclosing_slice()
            .map_err(|d| d.cause)?
            .ok_or("the build has no verified memory slice")?;
        let memory = cgroup::memory(&slice).map_err(|d| d.cause)?;
        if memory.is_none_or(|m| m.max == 0 || m.max > self.memory())
            || !fs::read_to_string(slice.join("memory.swap.max")).is_ok_and(|v| v.trim() == "0")
        {
            return Err("the build's slice does not prove a bounded no-swap grant".into());
        }
        claim(
            &self.store,
            budget,
            self.memory(),
            &self.record().ticket.who.worktree,
            Some((registration, slice)),
        )
        .map_err(|e| e.to_string())
    }
}

fn claim(
    store: &Store,
    budget: u64,
    growth: u64,
    checkout: &Path,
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
    let _admission = store.admission().map_err(diagnostic)?;
    let boot = crate::store::boot_id().map_err(diagnostic)?;
    let checkout = checkout.canonicalize()?;
    let checkout_identity = Identity::of(&checkout.metadata()?);
    let root = disk::root(store)?;
    let key = ProjectId::from_git_common_dir(&checkout).folder_name();
    let bucket = root.join(&key);
    let mut used = 0_u64;
    let mut pending = 0_u64;
    let mut evict = Vec::new();
    let mut ours = None;
    for item in root.read_dir()? {
        let item = item?;
        let path = item.path();
        let entry = disk::entry(&path, boot)?;
        let state = state(store, &path, &entry)?;
        match (item.file_name() == key.as_str(), state) {
            (true, State::Active(_)) => {
                return Err(io::Error::other(
                    "this checkout's RAM target is still pinned",
                ));
            }
            (true, State::Idle(size)) => {
                if entry.checkout != checkout || entry.checkout_identity != checkout_identity {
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
    evict.sort_by_key(|(when, path, _, _)| (*when, path.clone()));
    for (_, path, entry, size) in evict {
        if fits(&root, used, pending, growth, budget)? {
            break;
        }
        if let Ok(pin) = disk::pin(&path) {
            disk::evict(&path, &entry, pin)?;
            used = used.saturating_sub(size);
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
    disk::save(&bucket, &entry)?;
    Ok(Cache {
        dir: bucket.join(disk::PAYLOAD),
        _pin: pin,
    })
}

fn diagnostic(d: Box<fast_gate_diag::Diagnostic>) -> io::Error {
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
    match fs::read_to_string(slice.join("cgroup.events")) {
        Ok(text) => text.lines().any(|line| line == "populated 0"),
        Err(e) => {
            e.kind() == io::ErrorKind::NotFound
                && slice
                    .symlink_metadata()
                    .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconfigured_or_overbooked_caches_do_not_displace_pinned_targets() {
        let temp = tempfile::tempdir_in("/dev/shm").expect("private tmpfs");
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
    fn a_replaced_payload_or_a_bad_boot_claim_is_never_evicted() {
        let temp = tempfile::tempdir_in("/dev/shm").expect("private tmpfs");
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
