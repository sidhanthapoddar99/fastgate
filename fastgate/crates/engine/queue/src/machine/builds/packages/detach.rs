//! Retire a whole idle checkout before sending a compiler to disk. Only a
//! cache that can disappear without writing anything may leave this way.

use super::{Entry, FileLock, Kind, Pool, Usage, disk, pin, room, sum};
use std::io;
use std::path::Path;

impl Usage {
    /// The reservation limit applies to live files. Retiring files are
    /// still occupied bytes and still reduce real tmpfs and memory room.
    pub(super) fn live(&self) -> u64 {
        self.used.saturating_sub(self.retiring)
    }

    pub(super) fn admit(
        mut self,
        bucket: &Path,
        entry: &Entry,
        pool: &Pool,
        size: u64,
        growth: u64,
        kind: &Kind,
    ) -> io::Result<Option<Vec<disk::Removal>>> {
        let output = matches!(kind, Kind::Output { .. });
        if output
            && ((pool.initial == 0 && matches!(kind, Kind::Output { notes: None, .. }))
                || self
                    .used
                    .saturating_add(growth)
                    .saturating_add(self.headroom)
                    > pool.budget)
        {
            return Err(io::Error::other("space kept for compiler notes"));
        }
        if size == 0 {
            return Err(io::Error::other("no earlier build of it on the disk"));
        }
        if self.fits(bucket, entry, pool, growth)? {
            return Ok(Some(Vec::new()));
        }
        let need = sum(self.live(), growth)?.saturating_sub(pool.budget);
        if output || need <= self.outputs {
            return Ok(None);
        }
        let Some((bytes, jobs)) = self.prepare(need) else {
            return Ok(None);
        };
        self.retiring = sum(self.retiring, bytes)?;
        Ok(self.fits(bucket, entry, pool, growth)?.then_some(jobs))
    }

    fn fits(&self, bucket: &Path, entry: &Entry, pool: &Pool, growth: u64) -> io::Result<bool> {
        if sum(self.pending, growth)? > disk::free_tmpfs(bucket)? {
            return Err(io::Error::other("insufficient free tmpfs space"));
        }
        room(entry, pool, self, growth)
    }

    fn prepare(&mut self, need: u64) -> Option<(u64, Vec<disk::Removal>)> {
        self.idle.sort_by_key(|(_, entry)| entry.used_at);
        let mut bytes = 0;
        let mut jobs = Vec::new();
        for (path, entry) in &self.idle {
            let Some(pool) = &entry.packages else {
                continue;
            };
            if !pool.discardable() {
                continue;
            }
            let Ok(owner) = disk::pin(path) else { continue };
            if !pool.readers_gone(path) {
                continue;
            }
            let Ok(job) = disk::prepare(path, entry, owner) else {
                continue;
            };
            jobs.push(job);
            bytes = sum(bytes, entry.idle?).ok()?;
            if bytes >= need {
                return Some((bytes, jobs));
            }
        }
        None
    }
}

impl Pool {
    pub(in crate::machine::builds) fn discardable(&self) -> bool {
        if self
            .slots
            .values()
            .any(|s| s.pending != 0 || (s.output && s.bytes != 0))
        {
            return false;
        }
        let activity = self.activity();
        self.slots
            .values()
            .filter(|s| s.bytes != 0)
            .all(|s| !self.policy.keep(s, activity[&s.package].1))
    }

    /// The checkout pin excludes a new writer but a compiler writing to
    /// disk may still be reading this tree. New readers need our catalogue lock.
    pub(in crate::machine::builds) fn readers_gone(&self, path: &Path) -> bool {
        self.slots
            .iter()
            .filter(|(_, s)| s.bytes != 0 || s.pending != 0)
            .all(|(key, _)| pin(path, key).is_ok_and(|file| FileLock::try_exclusive(file).is_ok()))
    }
}

/// Publish the new reservation and the namespace changes in one locked
/// transaction. If any step fails, put the detached names back.
pub(super) fn publish(
    bucket: &Path,
    entry: &Entry,
    mut jobs: Vec<disk::Removal>,
) -> io::Result<()> {
    if jobs.is_empty() {
        return disk::save(bucket, entry);
    }
    let mut moved = 0;
    let mut install = || {
        for job in &mut jobs {
            job.detach()?;
            moved += 1;
        }
        disk::save(bucket, entry)
    };
    if let Err(error) = install() {
        for job in jobs[..moved].iter_mut().rev() {
            job.restore()?;
        }
        return Err(error);
    }
    // A failed spawn or an interrupted wrapper leaves a journalled retirement.
    #[cfg(test)]
    let stall = disk::take_eviction_stall();
    let _ = std::thread::Builder::new()
        .name("retire-builds".into())
        .spawn(move || {
            crate::machine::procs::give_way(None);
            #[cfg(test)]
            super::super::lru_tests::stall(stall);
            for job in jobs {
                let _ = job.finish_detached();
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests;
