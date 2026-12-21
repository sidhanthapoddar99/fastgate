//! Retiring scratch identities only on the boot in which they were recorded.

use crate::isolation::group::tree;
use crate::isolation::systemd::scope;
use fastgate_base::process::{is_uuid, linux::boot_id};
use std::fs::{self, DirEntry};
use std::io;
use std::path::Path;

const PREFIX: &str = "boot ";

pub(super) struct BootId(&'static str);

impl BootId {
    pub(super) fn current() -> io::Result<Self> {
        boot_id().map(Self)
    }

    pub(super) fn stamp(&self, payload: &[u8]) -> Vec<u8> {
        let mut record = format!("{PREFIX}{}\n", self.0).into_bytes();
        record.extend_from_slice(payload);
        record
    }

    fn classify<'a>(&self, record: &'a str) -> io::Result<Record<'a>> {
        let stamped = record
            .strip_prefix(PREFIX)
            .ok_or_else(|| io::Error::other("the record has no boot ID"))?;
        let (id, payload) = stamped
            .split_once('\n')
            .filter(|(id, _)| is_uuid(id))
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
    if let Some(resource) = name.to_str().and_then(|s| s.strip_prefix("resource-")) {
        let (tool, _) = resource
            .split_once('.')
            .filter(|(tool, _)| tool.starts_with("tool_"))
            .ok_or_else(|| io::Error::other("invalid resource capture name"))?;
        let capture = path.with_file_name(tool);
        if capture.try_exists()? || super::claim::marker(&capture)?.try_exists()? {
            return Err(io::Error::other("private resource capture has not retired"));
        }
        return Ok(());
    }
    let is_scope = name == "scope";
    let is_borrower = name == "native-borrower";
    if !is_scope && !is_borrower && !name.as_encoded_bytes().starts_with(b"group-") {
        return Ok(());
    }
    let text = fs::read_to_string(entry.path())?;
    let boot = boot
        .as_ref()
        .map_err(|why| io::Error::other(why.to_string()))?;
    match boot.classify(&text)? {
        Record::PreviousBoot => Ok(()),
        Record::Current(payload) => {
            if is_borrower {
                return retired_borrower(Path::new(payload));
            }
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

fn retired_borrower(path: &Path) -> io::Result<()> {
    use crate::isolation::systemd::{cgroup, lease::presence};
    if !path.starts_with(cgroup::ROOT)
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(io::Error::other("invalid native borrower allocation"));
    }
    if presence::populated(path).map_err(io::Error::other)? {
        return Err(io::Error::other(
            "the native borrower allocation is still in use",
        ));
    }
    Ok(())
}
