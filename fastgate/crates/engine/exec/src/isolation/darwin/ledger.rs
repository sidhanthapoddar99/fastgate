//! A session's ledger: every member its launcher's tracker saw, escapees included, written before
//! the next sample, so a process that outlives the launcher can still find each one. A ledger from
//! another boot names nobody. Each ledger names the launcher that wrote it, so a sweep ends only the
//! session its own launcher led.

use fastgate_base::process::{Birth, BootToken, Identity};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The ledger's file name for a launch: beside the launch's acknowledgement, with its run and
/// nonce.
pub fn name(run: &str, nonce: &str) -> String {
    format!("{run}+{nonce}.members")
}

/// A process as a ledger names it: its ID and birth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Named {
    pid: u32,
    /// A Darwin birth: seconds and microseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start: Option<(u64, u64)>,
    /// A Linux birth: clock ticks since this boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ticks: Option<u64>,
}

impl Named {
    pub(super) fn of(who: &Identity) -> Result<Self, String> {
        let (start, ticks) = match &who.birth {
            Birth::Darwin {
                start_sec,
                start_usec,
            } => (Some((*start_sec, *start_usec)), None),
            Birth::LinuxTicks { ticks, .. } => (None, Some(*ticks)),
            Birth::Windows { .. } => {
                return Err(format!("process {} has a Windows birth", who.pid));
            }
        };
        Ok(Self {
            pid: who.pid,
            start,
            ticks,
        })
    }

    pub(super) fn identity(&self, boot: &str) -> Result<Identity, String> {
        let birth = match (self.start, self.ticks) {
            (Some((start_sec, start_usec)), None) => Birth::Darwin {
                start_sec,
                start_usec,
            },
            (None, Some(ticks)) => Birth::LinuxTicks {
                ticks,
                boot: BootToken::new(boot),
            },
            _ => return Err(format!("process {} has no single birth", self.pid)),
        };
        Ok(Identity {
            pid: self.pid,
            birth,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Written {
    boot_id: String,
    launcher: Named,
    members: Vec<Named>,
}

/// The writer a launcher keeps.
#[derive(Debug)]
pub struct Ledger {
    file: PathBuf,
    launcher: Identity,
    max_bytes: usize,
}

impl Ledger {
    /// A ledger at `file`, written by `launcher`.
    pub fn new(file: &Path, launcher: Identity) -> Self {
        Self {
            file: file.to_path_buf(),
            launcher,
            max_bytes: fastgate_base::bounded_io::MAX_BYTES,
        }
    }

    #[cfg(test)]
    pub(super) fn with_limit(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Writes the ledger whole, naming `members`, so a reader never sees half of one.
    pub fn write(&self, members: &[Identity]) -> Result<(), String> {
        let written = Written {
            boot_id: fastgate_base::process::boot_id()
                .map_err(|e| format!("the boot token: {e}"))?
                .to_owned(),
            launcher: Named::of(&self.launcher)?,
            members: members.iter().map(Named::of).collect::<Result<_, _>>()?,
        };
        let data = serde_json::to_vec(&written).map_err(|e| e.to_string())?;
        if data.len() > self.max_bytes {
            return Err("the session's ledger exceeds 1 MiB".into());
        }
        let tmp = self.file.with_extension("members.new");
        std::fs::write(&tmp, data)
            .and_then(|()| std::fs::rename(&tmp, &self.file))
            .map_err(|e| format!("{} could not be written: {e}", self.file.display()))
    }
}

/// The members the ledger at `file` names: `None` when it was never written or is from another
/// boot, and an error when it is there but cannot be read.
pub fn read(file: &Path) -> Result<Option<Vec<Identity>>, String> {
    Ok(read_written(file)?.map(|(_, members)| members))
}

/// The members the ledger at `file` names when `launcher` wrote it in this boot. `None` when
/// there is no such ledger: never written, from another boot, or written by another launcher.
pub fn read_for(file: &Path, launcher: &Identity) -> Result<Option<Vec<Identity>>, String> {
    Ok(read_written(file)?
        .filter(|(writer, _)| writer == launcher)
        .map(|(_, members)| members))
}

/// The writer and the members of the ledger at `file`, when it was written in this boot.
fn read_written(file: &Path) -> Result<Option<(Identity, Vec<Identity>)>, String> {
    let text = match fastgate_base::bounded_io::text(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{} could not be read: {e}", file.display())),
    };
    let written: Written = serde_json::from_str(&text)
        .map_err(|e| format!("{} cannot be read: {e}", file.display()))?;
    let boot = fastgate_base::process::boot_id().map_err(|e| format!("the boot token: {e}"))?;
    if written.boot_id != boot {
        return Ok(None);
    }
    let launcher = written.launcher.identity(boot)?;
    let members = written
        .members
        .iter()
        .map(|named| named.identity(boot))
        .collect::<Result<_, _>>()?;
    Ok(Some((launcher, members)))
}

#[cfg(test)]
mod tests;
