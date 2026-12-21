//! The one build turn and the one amount of memory of a run, as a table in the run's own folder.
//!
//! Cargo reads its job count once, when it starts, so a build is given the run's whole width and
//! the run's builds go one at a time. The kernel shares the cores: a build has a lower priority
//! than the test cases beside it. What cannot be shared is memory, so everything that runs beside
//! a build is charged in the same table: a build for each of its compiler jobs, a case for itself,
//! and a suite of another runner what its language charges for its processes.
//!
//! The table is one file. It changes only under a lock of its own, in one step: read, decide, write
//! a new file and rename it over the old one. A reader so sees the old table or the new one, and a
//! process that dies halfway leaves the old one. All rules are in [`table`].

mod rule;
mod table;

use crate::jobs::JOB_BYTES;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::sync::lock;
use fastgate_run::machine::Allowance;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use table::{Answer, Ask, Table};

const FOLDER: &str = ".rust-build-turn";
const TABLE: &str = "table.json";
/// The lock is a file of its own and never replaced, so all who take it take the same one.
const LOCK: &str = "lock";
/// A table takes less than a hundred bytes for each worker.
const MOST_BYTES: usize = 1 << 20;
/// A change takes well under a millisecond. A lock that stays held this long never comes back.
const LOCKED_FOR: Duration = Duration::from_secs(10);
const UNENDED: &str = "the processes of an earlier build could not be shown to have ended";

/// The run's table.
#[derive(Debug, Clone)]
pub struct Turns {
    folder: Arc<Folder>,
}

/// The tables in which this process kept a grant.
static KEPT: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The part of the rule that needs no table: this thread, which is about to wait for `what`, holds
/// no grant.
pub(crate) use rule::waits as holds_none;

/// What one build, or one launch beside it, holds until this is dropped. By then all its processes
/// are gone.
#[derive(Debug)]
pub(crate) struct Grant {
    turns: Turns,
    member: String,
    held: Held,
    _holds: rule::Holding,
}

#[derive(Debug, Clone, Copy)]
enum Held {
    Jobs(u32),
    Bytes(u64),
    /// Its processes were not shown gone, so it stays in the table until the coordinator settles
    /// the worker.
    Kept,
}

impl Grant {
    /// The compiler jobs of a build.
    pub(crate) fn jobs(&self) -> Option<u32> {
        match self.held {
            Held::Jobs(jobs) => Some(jobs),
            Held::Bytes(_) | Held::Kept => None,
        }
    }

    /// Leaves it in the table, because its processes were not shown gone. From here the worker
    /// waits for nothing more of the run, so it ends and the coordinator can settle it.
    pub(crate) fn keep(mut self) {
        self.held = Held::Kept;
        lock(&KEPT).insert(self.turns.folder.path().to_owned());
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        let ask = match self.held {
            Held::Jobs(_) => Ask::BuildEnded,
            Held::Bytes(bytes) => Ask::CaseEnded { bytes },
            Held::Kept => return,
        };
        // What cannot be given back stays charged, so the run starts too little, never too much.
        let _ = self.turns.ask(&self.member, ask);
    }
}

/// A build in line for the turn, or that has it and collects its memory. It leaves when dropped.
#[derive(Debug)]
pub(crate) struct Line<'t> {
    turns: &'t Turns,
    member: &'t str,
    place: u32,
    granted: bool,
}

impl Line<'_> {
    /// The turn and the memory of a build of at most `width` jobs, or `None` while it waits.
    pub(crate) fn ready(&mut self, width: u32) -> Result<Option<Grant>, String> {
        let place = self.place;
        let answer = self.turns.ask(self.member, Ask::Build { place, width })?;
        let Answer::Granted(jobs) = answer else {
            return Ok(None);
        };
        self.granted = true;
        let jobs = u32::try_from(jobs).unwrap_or(width);
        Ok(Some(self.turns.grant(self.member, Held::Jobs(jobs))))
    }
}

impl Drop for Line<'_> {
    fn drop(&mut self) {
        if !self.granted {
            let _ = self.turns.ask(self.member, Ask::BuildEnded);
        }
    }
}

impl Turns {
    /// The table of the run in folder `run`, whose work shares `allowance`. The first to open it
    /// makes it, which is the coordinator before it starts a worker, or a run's only process.
    pub fn open(run: &Folder, allowance: Allowance) -> Result<Self, String> {
        let made = run.claim_child(FOLDER);
        let new = made.is_ok();
        let folder = made.or_else(|_| Folder::open_private(&run.path().join(FOLDER)))?;
        let turns = Self {
            folder: Arc::new(folder),
        };
        if new {
            turns.write(&Table::new(allowance, JOB_BYTES))?;
        }
        Ok(turns)
    }

    /// Every wait for something that another part of the run may hold asks here first. An error
    /// ends the wait: this worker kept a grant, so what it waits for may never come.
    #[track_caller]
    pub(crate) fn waits(&self, what: &str) -> Result<(), String> {
        rule::waits(what);
        if lock(&KEPT).contains(self.folder.path()) {
            return Err(UNENDED.into());
        }
        Ok(())
    }

    /// A build of `member`, whose target the run started as number `place`.
    pub(crate) fn line<'t>(&'t self, member: &'t str, place: u32) -> Line<'t> {
        Line {
            turns: self,
            member,
            place,
            granted: false,
        }
    }

    /// The memory of one launch of `member` that takes at most `each` bytes, or `None` while it is
    /// not free.
    pub(crate) fn launch(&self, member: &str, each: u64) -> Result<Option<Grant>, String> {
        Ok(match self.ask(member, Ask::Case { each })? {
            Answer::Granted(bytes) => Some(self.grant(member, Held::Bytes(bytes))),
            Answer::Wait => None,
        })
    }

    /// Takes the memory of a suite of `processes` that take at most `each` bytes. It is held until
    /// the coordinator settles `member`. `false` while it is not free.
    pub fn suite(&self, member: &str, processes: u32, each: u64) -> Result<bool, String> {
        let answer = self.ask(member, Ask::Suite { processes, each })?;
        Ok(answer != Answer::Wait)
    }

    /// The coordinator's word on the worker of `member`, which ended: all its processes are gone,
    /// or `lost` says why that could not be shown, and then nothing of the run starts any more.
    pub fn settle(&self, member: &str, lost: Option<&str>) -> Result<(), String> {
        let ask = lost.map_or(Ask::Gone, |why| Ask::Lost { why });
        self.ask(member, ask).map(drop)
    }

    fn grant(&self, member: &str, held: Held) -> Grant {
        Grant {
            turns: self.clone(),
            member: member.to_owned(),
            held,
            _holds: rule::Holding::here(),
        }
    }

    fn ask(&self, member: &str, ask: Ask<'_>) -> Result<Answer, String> {
        // A look first, so those who wait do not hold up those who change the table. Windows does
        // not replace a file that another process reads, so there every look takes the lock.
        if cfg!(unix) {
            let table = self.read()?;
            let (next, answer) = table.next(member, ask)?;
            if next == table {
                return Ok(answer);
            }
        }
        let _lock = self.lock()?;
        let table = self.read()?;
        let (next, answer) = table.next(member, ask)?;
        if next != table {
            self.write(&next)?;
        }
        Ok(answer)
    }

    fn lock(&self) -> Result<FileLock, String> {
        let path = self.folder.path().join(LOCK);
        let fault = |why: std::io::Error| format!("{}: {why}", path.display());
        let file = open_lock_file(&path).map_err(fault)?;
        FileLock::exclusive_until(file, Instant::now() + LOCKED_FOR, || Ok(()), fault)
    }

    fn read(&self) -> Result<Table, String> {
        let fault = |why: &str| format!("the run's memory table {why}");
        let bytes = self.folder.read_bounded(TABLE, MOST_BYTES)?;
        let bytes = bytes.ok_or_else(|| fault("is missing"))?;
        let table: Table = serde_json::from_slice(&bytes)
            .map_err(|why| fault(&format!("cannot be read: {why}")))?;
        if !table.known() {
            return Err(fault("is another version's"));
        }
        Ok(table)
    }

    fn write(&self, table: &Table) -> Result<(), String> {
        let bytes = serde_json::to_vec(table).map_err(|why| why.to_string())?;
        self.folder.replace(TABLE, &bytes)
    }
}

#[cfg(test)]
mod tests;
