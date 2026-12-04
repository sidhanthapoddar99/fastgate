//! Durable identification of a shared output's backing filesystem.

use crate::store::boot_id;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_process::client::{Capture, run};
use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Filesystem {
    Persistent {
        format: String,
        uuid: String,
        subvolume: Option<u64>,
    },
    // A tmpfs cannot persist its manifest across boots. The mount ID is local to the boot.
    Tmpfs {
        boot: String,
        mount: u64,
    },
}

#[derive(Deserialize)]
struct Mounts {
    filesystems: Vec<Mount>,
}

#[derive(Deserialize)]
struct Mount {
    id: u64,
    fstype: String,
    uuid: Option<String>,
}

pub(super) fn backing(path: &Path) -> Result<Filesystem> {
    let stat = statx(CWD, path, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID)
        .map_err(|e| uncertain(&format!("the output mount could not be read: {e}")))?;
    if stat.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(uncertain("the output mount ID is unavailable"));
    }
    filesystem(path, stat.stx_mnt_id)
}

fn filesystem(root: &Path, mount: u64) -> Result<Filesystem> {
    let mut query = Command::new("/usr/bin/findmnt");
    query
        .args([
            "--json",
            "--first-only",
            "--output",
            "ID,FSTYPE,UUID",
            "--target",
        ])
        .arg(root);
    let output = probe(&mut query, "filesystem UUID")?;
    let found: Mounts = serde_json::from_slice(&output)
        .map_err(|e| uncertain(&format!("the filesystem UUID could not be read: {e}")))?;
    let [row] = found.filesystems.as_slice() else {
        return Err(uncertain("the ledger's mount could not be identified"));
    };
    if row.id != mount {
        return Err(uncertain("the filesystem UUID was for another mount"));
    }
    if row.fstype == "tmpfs" {
        return Ok(Filesystem::Tmpfs {
            boot: boot_id()?.into(),
            mount,
        });
    }
    let uuid = row
        .uuid
        .as_ref()
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        })
        .ok_or_else(|| uncertain("the ledger filesystem has no verified UUID"))?;
    let subvolume = if row.fstype == "btrfs" {
        Some(btrfs_subvolume(root)?)
    } else {
        None
    };
    Ok(Filesystem::Persistent {
        format: row.fstype.clone(),
        uuid: uuid.clone(),
        subvolume,
    })
}

fn btrfs_subvolume(root: &Path) -> Result<u64> {
    let mut query = Command::new("/usr/bin/btrfs");
    query.args(["inspect-internal", "rootid"]).arg(root);
    let output = probe(&mut query, "Btrfs subvolume ID")?;
    std::str::from_utf8(&output)
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|id| *id != 0)
        .ok_or_else(|| uncertain("the Btrfs subvolume ID could not be read"))
}

fn probe(query: &mut Command, name: &str) -> Result<Vec<u8>> {
    let (status, bytes) = run(query, Capture::Stdout, Duration::from_secs(5))
        .map_err(|e| uncertain(&format!("the {name} could not be read: {e}")))?;
    if !status.success() {
        return Err(uncertain(&format!("the {name} query exited {status}")));
    }
    Ok(bytes)
}

fn uncertain(why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::UNREADABLE_ENTRY,
        format!("the output backing cannot be verified: {why}"),
    )
    .into()
}
