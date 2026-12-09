//! Retiring scratch identities only on the boot in which they were recorded.

use crate::process::{scope, tree};
use fastgate_base::proc;
use std::fs::{self, DirEntry};
use std::io;
use std::path::Path;

const PREFIX: &str = "boot ";

pub(super) struct BootId(String);

impl BootId {
    pub(super) fn current() -> io::Result<Self> {
        proc::boot_id().map(Self)
    }

    pub(super) fn stamp(&self, payload: &[u8]) -> Vec<u8> {
        let mut record = format!("{PREFIX}{}\n", self.0).into_bytes();
        record.extend_from_slice(payload);
        record
    }

    fn classify<'a>(&self, record: &'a str) -> io::Result<Record<'a>> {
        let Some(stamped) = record.strip_prefix(PREFIX) else {
            return Ok(Record::Legacy);
        };
        let (id, payload) = stamped
            .split_once('\n')
            .filter(|(id, _)| proc::is_boot_id(id))
            .ok_or_else(|| io::Error::other("invalid boot ID in scratch record"))?;
        Ok(if id == self.0 {
            Record::Current(payload.trim())
        } else {
            Record::PreviousBoot
        })
    }
}

enum Record<'a> {
    Current(&'a str),
    PreviousBoot,
    Legacy,
}

pub(super) enum Recovered {
    Complete,
    Keep(Vec<(std::path::PathBuf, io::Error)>),
}

pub(super) fn recover(path: &Path, boot: &io::Result<BootId>) -> io::Result<Recovered> {
    let mut faults = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if let Err(why) = recover_entry(path, &entry, boot) {
            faults.push((entry.path(), why));
        }
    }
    Ok(if faults.is_empty() {
        Recovered::Complete
    } else {
        Recovered::Keep(faults)
    })
}

fn recover_entry(path: &Path, entry: &DirEntry, boot: &io::Result<BootId>) -> io::Result<()> {
    let name = entry.file_name();
    let is_scope = name == "scope";
    if !is_scope && !name.as_encoded_bytes().starts_with(b"group-") {
        return Ok(());
    }
    let text = fs::read_to_string(entry.path())?;
    let boot = boot
        .as_ref()
        .map_err(|why| io::Error::other(why.to_string()))?;
    match boot.classify(&text)? {
        Record::PreviousBoot => Ok(()),
        Record::Legacy => Err(io::Error::other("the record has no boot ID")),
        Record::Current(payload) => {
            if is_scope {
                let run = path
                    .file_name()
                    .and_then(|id| id.to_str())
                    .ok_or_else(|| io::Error::other("invalid scratch run ID"))?;
                scope::recover(run, payload).map_err(io::Error::from)
            } else {
                recover_group(payload)
            }
        }
    }
}

fn recover_group(text: &str) -> io::Result<()> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    let [pid, group, start] = fields.as_slice() else {
        return Err(io::Error::other("invalid scratch group record"));
    };
    let bad = || io::Error::other("invalid scratch group identity");
    // A group the sweep could not prove gone may still run, so it is never counted as harmless.
    tree::recover_group(
        pid.parse().map_err(|_| bad())?,
        group.parse().map_err(|_| bad())?,
        start.parse().map_err(|_| bad())?,
    )
    .map_err(|why| scope::fault::Fault::new(scope::fault::Kind::Running, why).into())
}
