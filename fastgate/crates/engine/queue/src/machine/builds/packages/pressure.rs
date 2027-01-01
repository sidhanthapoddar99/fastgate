//! Cargo announces each unit at its compiler launch. A single background pass
//! grows with the measured requests that overlap, including those sent to disk.

use super::{Stage, lock, save::Work};
use crate::machine::procs;
use fastgate_base::fs::flock::{self, FileLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(in crate::machine::builds) struct Saver {
    pub(super) address: String,
    written: Arc<AtomicU64>,
    spilled: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

fn address(name: &str) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(name.as_bytes())
}

pub(super) fn wake(name: &str, amount: u64) {
    let send = || -> io::Result<()> {
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        socket.send_to_addr(&amount.to_le_bytes(), &address(name)?)?;
        Ok(())
    };
    let _ = send();
}

impl Saver {
    pub(super) fn start(bucket: &Path, boot: &str, queue: &Path, stage: Stage) -> io::Result<Self> {
        // The previous saver may still own its socket while it finishes
        // publishing. A new claim never waits for it, even in the same process.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "fastgate-{}-{}-{}",
            std::process::id(),
            rustix::fs::stat(bucket)?.st_ino,
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let socket = UnixDatagram::bind_addr(&address(&name)?)?;
        let written = Arc::new(AtomicU64::new(0));
        let spilled = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let saver = Self {
            address: name.clone(),
            written: written.clone(),
            spilled: spilled.clone(),
            stop: stop.clone(),
        };
        let bucket = bucket.to_owned();
        let serial = queue.join("save-ram.lock");
        let boot = boot.to_owned();
        std::thread::Builder::new()
            .name("save-notes".into())
            .spawn(move || {
                let work = Work {
                    bucket: &bucket,
                    address: &name,
                    boot: &boot,
                    written: &written,
                    spilled: &spilled,
                    stop: &stop,
                    stage,
                };
                listen(&work, &socket, &serial);
            })?;
        Ok(saver)
    }

    pub(super) fn spilled(&self) -> u64 {
        self.spilled.load(Ordering::Relaxed)
    }

    pub(super) fn bytes(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        wake(&self.address, 0);
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Demand {
    // A refused unit may have no slot. Protect all its siblings until
    // the next run resets demand, even after the compiler exits.
    #[serde(default)]
    pub(super) touched: BTreeSet<String>,
    peak: u64,
    missed: BTreeMap<PathBuf, Miss>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Miss {
    pid: u32,
    birth: Option<u64>,
    bytes: u64,
}

impl Demand {
    pub(super) fn active(&self) -> bool {
        !self.missed.is_empty()
    }

    /// A refusal contributes to the next edit's target, never to the live
    /// reservation. Retire it with its wrapper, so successive waves reuse space.
    pub(super) fn record(
        &mut self,
        key: &Path,
        reserved: u64,
        growth: u64,
        fits: bool,
        ceiling: u64,
    ) -> Option<u64> {
        self.missed.retain(|key0, miss| {
            key0 != key
                && miss
                    .birth
                    .is_some_and(|birth| procs::same_process(miss.pid, birth))
        });
        if !fits {
            let pid = std::process::id();
            self.missed.insert(
                key.into(),
                Miss {
                    pid,
                    birth: procs::start_of(pid),
                    bytes: growth,
                },
            );
        }
        if self.missed.is_empty() {
            return None;
        }
        let granted = if fits {
            reserved.saturating_add(growth)
        } else {
            reserved
        };
        let peak = self
            .missed
            .values()
            .fold(granted, |n, m| n.saturating_add(m.bytes))
            .min(ceiling);
        if peak <= self.peak {
            return None;
        }
        self.peak = peak;
        Some(peak)
    }
}

fn low_priority() {
    use std::process::{Command, Stdio};
    procs::give_way(None);
    // The kernel applies this to the saver thread alone. Some containers
    // lack ionice. Keep the reduced CPU priority there.
    let tid = rustix::thread::gettid().as_raw_pid().to_string();
    let _ = fastgate_base::launch::status(
        Command::new("/usr/bin/ionice")
            .args(["-c", "3", "-p", &tid])
            .stderr(Stdio::null()),
    );
}

fn listen(work: &Work<'_>, socket: &UnixDatagram, serial: &Path) {
    let mut bytes = [0; 8];
    let mut seen = 0;
    while let Ok(8) = socket.recv(&mut bytes) {
        if work.stop.load(Ordering::Acquire) {
            break;
        }
        if u64::from_le_bytes(bytes) <= seen {
            continue;
        }
        if seen == 0 {
            low_priority();
        }
        // Only background threads queue here. A compiler never takes this lock.
        let Ok(_owner) =
            flock::open_private_lock(serial, "invalid saver lock").and_then(FileLock::exclusive)
        else {
            continue;
        };
        let mut next = || need(work, &mut seen).unwrap_or_default();
        let left = next();
        if left.0 > 0 {
            let _ = work.reclaim(left, next);
        }
    }
}

/// Recheck after freeing whole packages. Another compiler may have raised
/// the target while this saver was copying. Its live grant is already in usage.
fn need(work: &Work<'_>, seen: &mut u64) -> io::Result<(u64, u64)> {
    let _lock = lock(work.bucket)?;
    let (usage, entry) = super::usage(work.bucket, work.boot)?;
    let pool = entry.packages.ok_or(rustix::io::Errno::STALE)?;
    if pool.demand.peak <= *seen || work.stop.load(Ordering::Acquire) {
        return Ok((0, 0));
    }
    *seen = pool.demand.peak;
    let needed = usage
        .live()
        .saturating_sub(pool.pending()?)
        .saturating_add(*seen)
        .saturating_sub(pool.budget);
    Ok((needed, needed.saturating_sub(usage.outputs)))
}

#[cfg(test)]
mod tests;
