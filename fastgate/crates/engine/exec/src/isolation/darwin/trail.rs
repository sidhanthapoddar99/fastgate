//! What a capture leaves in its folder, so that a later process can prove that none of the
//! capture's commands still runs, although their own fastgate was killed.
//!
//! Two things show it together. The standard input of each command is a file that this process has
//! locked. The command and all that it starts share that lock from their first moment, so while one
//! of them has that input, nobody else gets the lock, even when the owner died between a start and
//! its note of it. A process that gave its input away is found by the ledger of its command, which
//! names each process that was seen, and by the command's process group.

use super::census::{self, Leader, Seen, seen};
use super::ledger::{self, Ledger, Named};
use super::source::{Native, Proc, ProcSource, Read, own_session};
use super::tracker::Tracker;
use crate::isolation::handle::Census;
use fastgate_base::fs::flock;
use fastgate_base::process::{Identity, boot_id};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// The empty file that each command gets as its input.
const INPUT: &str = "input.lock";
/// The ledger of one command ends in this, after its process ID.
const LEDGER: &str = "members";
/// How often it looks again for a command that still runs.
const AGAIN: Duration = Duration::from_millis(50);

/// The owner's side: what each command of one capture gets.
#[derive(Debug)]
pub(crate) struct Trail {
    folder: PathBuf,
    input: File,
    owner: Identity,
}

/// What a queue entry says about a capture.
#[derive(Serialize, Deserialize)]
struct Record {
    boot: String,
    owner: Named,
    session: u32,
    folder: PathBuf,
}

impl Trail {
    /// Begins one in the capture's own `folder`, before its first command starts.
    pub(crate) fn begin(folder: &Path) -> Result<Self, String> {
        let path = folder.join(INPUT);
        let unmade = |why: std::io::Error| format!("the commands' input cannot be made: {why}");
        flock::open_private_lock(&path, "the commands' input is no plain file").map_err(unmade)?;
        // The commands can only read it, and it is empty.
        let input = File::open(&path).map_err(unmade)?;
        input
            .try_lock()
            .map_err(|why| format!("the commands' input cannot be locked: {why}"))?;
        Ok(Self {
            folder: folder.to_owned(),
            input,
            owner: Identity::this().map_err(|why| why.to_string())?,
        })
    }

    pub(crate) fn record(&self) -> Result<String, String> {
        let record = Record {
            boot: boot_id().map_err(|why| why.to_string())?.to_owned(),
            owner: Named::of(&self.owner)?,
            session: own_session()?,
            folder: self.folder.clone(),
        };
        serde_json::to_string(&record).map_err(|why| why.to_string())
    }

    /// The standard input for the next command.
    pub(crate) fn input(&self) -> std::io::Result<Stdio> {
        self.input.try_clone().map(Stdio::from)
    }

    /// Where the processes of the command with the ID `leader` are named.
    pub(crate) fn ledger(&self, leader: u32) -> Ledger {
        let file = self.folder.join(format!("{leader}.{LEDGER}"));
        Ledger::new(&file, self.owner.clone())
    }
}

/// Shows that no command of the capture in `record` runs any more, or says what is in the way. It
/// ends nothing itself. What is on its way out gets `within` for that.
pub(crate) fn gone(record: &str, within: Duration) -> Result<(), String> {
    let record: Record = serde_json::from_str(record).map_err(|_| "invalid recovery scope")?;
    let boot = boot_id().map_err(|why| format!("this boot is not known: {why}"))?;
    if record.boot != boot {
        return Ok(());
    }
    // An owner removes the folder itself, once each of its commands was shown ended.
    let there = record.folder.try_exists();
    if !there.map_err(|why| format!("{} cannot be read: {why}", record.folder.display()))? {
        return Ok(());
    }
    let owner = record.owner.identity(boot)?;
    let own = owner == Identity::this().map_err(|why| why.to_string())?;
    if !own {
        match seen(&Native, &owner, Leader::NONE) {
            Seen::Running => {
                return Err(format!(
                    "the fastgate that ran its commands still runs, as process {}. Wait until it \
                     ends, or end it. {THEN}",
                    owner.pid
                ));
            }
            Seen::Unread(why) => return Err(format!("process {} is unknown: {why}", owner.pid)),
            Seen::Ended => {}
        }
    }
    let until = Instant::now() + within;
    loop {
        match record.quiet(&owner, own) {
            Ok(()) => return Ok(()),
            Err(why) if Instant::now() >= until => return Err(why),
            Err(_) => std::thread::sleep(AGAIN),
        }
    }
}

const THEN: &str = "Then run `fastgate resources gc`";

impl Record {
    /// Whether every command has ended. An `own` capture still has the lock itself.
    fn quiet(&self, owner: &Identity, own: bool) -> Result<(), String> {
        let unread = |why| format!("{} cannot be read: {why}", self.folder.display());
        for entry in std::fs::read_dir(&self.folder).map_err(unread)? {
            let path = entry.map_err(unread)?.path();
            if path.extension().is_some_and(|end| end == LEDGER) {
                self.ended(owner, &path)?;
            }
        }
        if own {
            return Ok(());
        }
        match flock::held(&self.folder.join(INPUT)) {
            Some(false) => Ok(()),
            Some(true) => Err(format!(
                "a command of a fastgate that was killed still runs, and has {} open. Wait until \
                 it ends, or end it. {THEN}",
                self.folder.join(INPUT).display()
            )),
            None => Err(format!("{} cannot be locked", self.folder.display())),
        }
    }

    /// Whether every process of the command that `file` is about has ended.
    fn ended(&self, owner: &Identity, file: &Path) -> Result<(), String> {
        let members = ledger::read_for(file, owner)?.unwrap_or_default();
        let Some(leader) = members.first() else {
            return Err(format!("{} names no process", file.display()));
        };
        let mut tracker = Tracker::new(self.session, false, std::process::id());
        // A leader's ID that names another process now was free, so its group had ended.
        if !matches!(Native.read(leader.pid), Read::Live(now) if now.identity != *leader) {
            tracker.add_group(&Proc {
                identity: leader.clone(),
                parent: owner.pid,
                group: leader.pid,
                session: self.session,
            });
        }
        for member in &members {
            if let Read::Live(now) = Native.read(member.pid)
                && now.identity == *member
            {
                tracker.take(&now);
            }
        }
        match census::census(&mut tracker, &Native, Leader::NONE) {
            Census::Empty(_) => Ok(()),
            Census::Populated { .. } => {
                let pids = tracker.unended().into_iter();
                let pids: Vec<_> = pids.map(|member| member.pid.to_string()).collect();
                Err(format!(
                    "a command of a fastgate that was killed still runs, as process {}. Wait \
                     until it ends, or end it. {THEN}",
                    pids.join(", ")
                ))
            }
            Census::Unreadable(why) => Err(why),
        }
    }
}

#[cfg(test)]
mod tests;
