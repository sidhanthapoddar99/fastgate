//! Retiring scratch identities only on the boot in which they were recorded.

use super::recovery_result;
use crate::process::{scope, tree};
use std::fs::{self, DirEntry};
use std::io;
use std::path::Path;

const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const PREFIX: &str = "boot ";

pub(super) struct BootId(String);

impl BootId {
    pub(super) fn current() -> io::Result<Self> {
        let id = fs::read_to_string(BOOT_ID)?;
        let id = id.trim();
        if !valid_id(id) {
            return Err(io::Error::other("the kernel boot ID is malformed"));
        }
        Ok(Self(id.to_owned()))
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
            .filter(|(id, _)| valid_id(id))
            .ok_or_else(|| io::Error::other("invalid boot ID in scratch record"))?;
        Ok(if id == self.0 {
            Record::Current(payload.trim())
        } else {
            Record::PreviousBoot
        })
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

enum Record<'a> {
    Current(&'a str),
    PreviousBoot,
    Legacy,
}

#[derive(PartialEq, Eq)]
pub(super) enum Recovered {
    Complete,
    PreserveLegacy,
}

pub(super) fn recover(path: &Path, boot: &BootId) -> io::Result<Recovered> {
    let mut recovered = Recovered::Complete;
    let mut faults = Vec::new();
    for entry in fs::read_dir(path)? {
        match entry.and_then(|entry| recover_entry(path, &entry, boot)) {
            Ok(Recovered::Complete) => {}
            Ok(Recovered::PreserveLegacy) => recovered = Recovered::PreserveLegacy,
            Err(why) => faults.push(why.to_string()),
        }
    }
    recovery_result(faults)?;
    Ok(recovered)
}

fn recover_entry(path: &Path, entry: &DirEntry, boot: &BootId) -> io::Result<Recovered> {
    let name = entry.file_name();
    let is_scope = name == "scope";
    if !is_scope && !name.as_encoded_bytes().starts_with(b"group-") {
        return Ok(Recovered::Complete);
    }
    let text = fs::read_to_string(entry.path())?;
    match boot.classify(&text)? {
        Record::PreviousBoot => Ok(Recovered::Complete),
        // A record written without a boot ID cannot authorize signalling. Keep its raw
        // scratch private, and let other runs start.
        Record::Legacy => Ok(Recovered::PreserveLegacy),
        Record::Current(payload) => {
            if is_scope {
                let run = path
                    .file_name()
                    .and_then(|id| id.to_str())
                    .ok_or_else(|| io::Error::other("invalid scratch run ID"))?;
                scope::recover(run, payload).map_err(io::Error::other)?;
            } else {
                recover_group(payload)?;
            }
            Ok(Recovered::Complete)
        }
    }
}

fn recover_group(text: &str) -> io::Result<()> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    let [pid, group, start] = fields.as_slice() else {
        return Err(io::Error::other("invalid scratch group record"));
    };
    let bad = || io::Error::other("invalid scratch group identity");
    tree::recover_group(
        pid.parse().map_err(|_| bad())?,
        group.parse().map_err(|_| bad())?,
        start.parse().map_err(|_| bad())?,
    )
    .map_err(io::Error::other)
}
