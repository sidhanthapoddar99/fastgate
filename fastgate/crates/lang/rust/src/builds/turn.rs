//! The one build turn and the one memory allowance of a run, as files in the run's own folder.
//!
//! Cargo reads its job count once, when it starts, so a build is given the run's whole width and
//! the run's builds go one at a time. The kernel shares the cores: a build has a lower priority
//! than the test cases beside it. What cannot be shared is memory. A run with a memory limit cuts
//! it into units, and everything that runs beside a build holds units: a build for each of its
//! compiler jobs, a case for itself, and a suite of another runner what its language charges
//! for its processes.
//!
//! The folder holds:
//! - `turn`: locked by the worker whose build runs.
//! - `owner`: names the target whose build runs. A build that ended removes it. A worker that died
//!   leaves it, because its compilers may still run, and only the coordinator removes it, once it
//!   has shown the worker's processes retired.
//! - `waits-<place>`: locked by a build in line for the turn.
//! - `lost`: what the coordinator makes of `owner` when it could not show that. Nothing builds after.
//! - `door`: locked while a build collects units, so nobody else takes the ones it waits for.
//! - `suites`: the units the coordinator holds for suites, which stay held long.
//! - `unit-<k>`: locked by whoever holds the unit, so it is free the moment its holder ends.

use crate::jobs::{CASE_BYTES, JOB_BYTES};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_base::fs::flock::{FileLock, held, open_lock_file};
use std::fs::TryLockError;
use std::path::PathBuf;

const FOLDER: &str = ".rust-build-turn";
const WAITS: &str = "waits-";
const UNENDED: &str = "the processes of an earlier build could not be shown to have ended";
/// The largest size that both a case and a compiler job are a whole number of.
const UNIT: u64 = 512 << 20;
const CASE: u32 = (CASE_BYTES / UNIT) as u32;
const JOB: u32 = (JOB_BYTES / UNIT) as u32;

/// The run's turn and its units. `units` is `None` for a run with no memory limit.
#[derive(Debug, Clone)]
pub struct Turns {
    folder: PathBuf,
    units: Option<u32>,
}

/// Units of the run's memory, free again when this is dropped.
#[derive(Debug, Default)]
pub struct Held(Vec<FileLock>);

/// The run's build turn. Its owner's name stays behind unless [`Turn::end`] is called.
#[derive(Debug)]
pub(crate) struct Turn {
    _lock: FileLock,
    owner: PathBuf,
}

impl Turn {
    /// The build and every process it started are gone.
    pub(crate) fn end(self) {
        let _ = std::fs::remove_file(&self.owner);
    }
}

/// Reads any lock but a free one as taken.
fn free(path: &std::path::Path) -> Result<Option<FileLock>, String> {
    let file = open_lock_file(path).map_err(|why| format!("{}: {why}", path.display()))?;
    match FileLock::try_exclusive(file) {
        Ok(held) => Ok(Some(held)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(why)) => Err(format!("{}: {why}", path.display())),
    }
}

impl Turns {
    /// The files of the run in folder `run`, whose work may take `memory` bytes. The first to open
    /// them makes them.
    pub fn open(run: &Folder, memory: Option<u64>) -> Result<Self, String> {
        let folder = super::child(run, FOLDER)?.path().to_owned();
        let units = memory.map(|bytes| u32::try_from(bytes / UNIT).unwrap_or(u32::MAX));
        Ok(Self { folder, units })
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// Stands in line for the run's turn at `place`, until this is dropped.
    pub(crate) fn wait(&self, place: u32) -> Result<Waiting<'_>, String> {
        let name = format!("{WAITS}{place}");
        let line = open_lock_file(&self.file(&name)).map_err(|why| why.to_string())?;
        let line = FileLock::past_looks(line).map_err(|_| format!("`{name}` is taken"))?;
        Ok(Waiting {
            turns: self,
            place,
            _line: line,
        })
    }

    /// Whether a build of an earlier place than `place` waits too.
    fn behind(&self, place: u32) -> Result<bool, String> {
        let entries = std::fs::read_dir(&self.folder).map_err(|why| why.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|why| why.to_string())?;
            let name = entry.file_name();
            let other = name.to_str().and_then(|name| name.strip_prefix(WAITS));
            let other = other.and_then(|other| other.parse::<u32>().ok());
            if other.is_some_and(|other| other < place) && held(&entry.path()) != Some(false) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn take(&self, member: &str) -> Result<Option<Turn>, String> {
        self.usable()?;
        let owner = self.file("owner");
        // One target builds one thing at a time, so it kept this turn itself, because it could not
        // show that build ended.
        if std::fs::read_to_string(&owner).is_ok_and(|name| name == member) {
            return Err(UNENDED.into());
        }
        let Some(lock) = free(&self.file("turn"))? else {
            return Ok(None);
        };
        // Its worker is gone, and the coordinator has not yet shown its compilers gone too.
        if owner.exists() {
            return Ok(None);
        }
        std::fs::write(&owner, member).map_err(|why| why.to_string())?;
        Ok(Some(Turn { _lock: lock, owner }))
    }

    fn usable(&self) -> Result<(), String> {
        if self.file("lost").exists() {
            return Err(UNENDED.into());
        }
        Ok(())
    }

    /// Whether a build's worker is gone while its compilers may still run.
    fn orphaned(&self) -> bool {
        self.file("owner").exists() && held(&self.file("turn")) == Some(false)
    }

    /// The compiler jobs of a build that may use `width` threads: as many as fit beside the suites
    /// that hold memory now. An error when not one would fit in the run at all.
    fn jobs(&self, width: u32) -> Result<u32, String> {
        let Some(units) = self.units else {
            return Ok(width);
        };
        if units < JOB {
            return Err(format!(
                "the memory limit cannot fund one compiler job ({} MiB)",
                JOB_BYTES >> 20
            ));
        }
        let suites = std::fs::read_to_string(self.file("suites")).unwrap_or_default();
        let suites = suites.trim().parse::<u32>().unwrap_or(0);
        Ok(width.min(units.saturating_sub(suites) / JOB))
    }

    /// Starts to collect the memory of a build. Only the build that has the turn does.
    pub(crate) fn collect(&self) -> Collecting<'_> {
        Collecting {
            turns: self,
            door: None,
            held: Held::default(),
        }
    }

    /// Keeps everyone else from taking units until the lock is dropped.
    fn shut(&self) -> Result<FileLock, String> {
        let door = open_lock_file(&self.file("door")).map_err(|why| why.to_string())?;
        FileLock::past_looks(door).map_err(|_| "another build collects its memory".to_owned())
    }

    /// The memory of one case, or of one compiler `job`, or `None` while it is not free.
    pub(crate) fn one(&self, job: bool) -> Result<Option<Held>, String> {
        self.whole(if job { JOB } else { CASE })
    }

    /// The memory of a suite charged `bytes`, or `None` while it is not free. A suite that asks for
    /// more than the run has takes all of it.
    pub fn suite(&self, bytes: u64) -> Result<Option<Held>, String> {
        let units = u32::try_from(bytes.div_ceil(UNIT)).unwrap_or(u32::MAX);
        self.whole(units.min(self.units.unwrap_or(0)))
    }

    /// Exactly `count` units, or none.
    fn whole(&self, count: u32) -> Result<Option<Held>, String> {
        if self.units.is_none() {
            return Ok(Some(Held::default()));
        }
        self.usable()?;
        // A look, so those who start work at once do not shut each other out.
        if held(&self.file("door")) != Some(false) || self.orphaned() {
            return Ok(None);
        }
        // Two workers of one target would each take a part of what is left, and neither enough.
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = fastgate_base::sync::lock(&ONE_AT_A_TIME);
        let mut held = Held::default();
        self.gather(&mut held, count)?;
        Ok((held.0.len() == count as usize).then_some(held))
    }

    /// Adds free units to `held` until it has `count`.
    fn gather(&self, held: &mut Held, count: u32) -> Result<(), String> {
        for unit in 0..self.units.unwrap_or(0) {
            if held.0.len() >= count as usize {
                break;
            }
            held.0.extend(free(&self.file(&format!("unit-{unit}")))?);
        }
        Ok(())
    }

    /// Says how many units the coordinator holds for suites.
    pub fn suites<'h>(&self, held: impl Iterator<Item = &'h Held>) -> Result<(), String> {
        let units: usize = held.map(|held| held.0.len()).sum();
        fastgate_base::fs::atomic::write_unflushed(
            &self.file("suites"),
            units.to_string().as_bytes(),
        )
        .map_err(|why| why.to_string())
    }

    /// The worker that ran `member` ended. When every process it started is shown `gone`, a build
    /// it left behind has ended too.
    pub fn ended(&self, member: &str, gone: bool) -> Result<(), String> {
        let owner = self.file("owner");
        if std::fs::read_to_string(&owner).is_ok_and(|name| name == member) {
            let done = if gone {
                std::fs::remove_file(&owner)
            } else {
                std::fs::rename(&owner, self.file("lost"))
            };
            return done.map_err(|why| why.to_string());
        }
        Ok(())
    }
}

/// A build that waits for the run's turn.
#[derive(Debug)]
pub(crate) struct Waiting<'t> {
    turns: &'t Turns,
    place: u32,
    _line: FileLock,
}

impl Waiting<'_> {
    /// Takes the turn for the target `member`, or `None` while another build has it or goes first.
    pub(crate) fn take(&self, member: &str) -> Result<Option<Turn>, String> {
        if self.turns.behind(self.place)? {
            return Ok(None);
        }
        self.turns.take(member)
    }
}

/// A build that waits for its memory. While the run's suites leave room for a job of it, nothing
/// else starts, so what it waits for comes free. While they do not, it waits for a suite and the
/// cases go on.
#[derive(Debug)]
pub(crate) struct Collecting<'t> {
    turns: &'t Turns,
    door: Option<FileLock>,
    held: Held,
}

impl Collecting<'_> {
    /// The jobs a build of `width` threads starts with, once their memory is held, else `None`.
    /// It waits for its cases to end and never starts narrow because of them, because it could not
    /// grow after.
    pub(crate) fn ready(&mut self, width: u32) -> Result<Option<u32>, String> {
        let jobs = self.turns.jobs(width)?;
        if self.turns.units.is_none() {
            return Ok(Some(jobs));
        }
        let count = jobs * JOB;
        self.held.0.truncate(count as usize);
        if jobs == 0 {
            self.door = None;
            return Ok(None);
        }
        if self.door.is_none() {
            self.door = Some(self.turns.shut()?);
        }
        self.turns.gather(&mut self.held, count)?;
        Ok((self.held.0.len() == count as usize).then_some(jobs))
    }

    pub(crate) fn done(self) -> Held {
        self.held
    }
}

#[cfg(test)]
mod tests;
