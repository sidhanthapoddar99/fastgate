//! The activation survives boot-local device numbering changes. Device numbers pin open
//! stores within a boot. The manifest identifies a filesystem and its actual directories.

use super::{LIVE, Store, uncertain};
use crate::store::{boot_id, layout, pin};
use fast_gate_diag::Result;
use fast_gate_process::client::{Capture, run};
use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stable {
    filesystem: Filesystem,
    legacy: Vec<Directory>,
    jobs: Vec<Directory>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(in crate::store) enum Filesystem {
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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Directory {
    inode: u64,
    birth_seconds: i64,
    birth_nanos: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Live {
    mount: u64,
    legacy: Vec<Directory>,
    jobs: Vec<Directory>,
    legacy_pins: Vec<(u64, u64)>,
    pub(super) job_pins: Vec<(u64, u64)>,
}

impl Live {
    pub(super) fn read(legacy: &Store, jobs: &Path) -> Result<Self> {
        legacy.check_pinned()?;
        layout(jobs)?;
        let (mount, _) = directory(legacy.root())?;
        let legacy_pins = pin(legacy.root())?;
        let job_pins = pin(jobs)?;
        let device = legacy_pins[0].0;
        if legacy_pins
            .iter()
            .chain(&job_pins)
            .any(|pin| pin.0 != device)
        {
            return Err(uncertain(
                "the ledger directories cross a filesystem or subvolume",
            ));
        }
        Ok(Self {
            mount,
            legacy: directories(legacy.root(), mount)?,
            jobs: directories(jobs, mount)?,
            legacy_pins,
            job_pins,
        })
    }

    pub(super) fn identify(&self, legacy: &Store, jobs: &Path) -> Result<Stable> {
        let filesystem = filesystem(legacy.root(), self.mount)?;
        if Self::read(legacy, jobs)? != *self {
            return Err(uncertain("the ledger changed while proving its filesystem"));
        }
        Ok(self.stable(filesystem))
    }

    fn stable(&self, filesystem: Filesystem) -> Stable {
        Stable {
            filesystem,
            legacy: self.legacy.clone(),
            jobs: self.jobs.clone(),
        }
    }

    #[cfg(test)]
    pub(super) fn renumbered_sample(mut self, persisted: &Stable) -> Stable {
        let before = self.job_pins.clone();
        for (device, _) in self.legacy_pins.iter_mut().chain(&mut self.job_pins) {
            *device ^= 1;
        }
        assert_ne!(before, self.job_pins);
        self.stable(persisted.filesystem.clone())
    }
}

fn directories(root: &Path, mount: u64) -> Result<Vec<Directory>> {
    std::iter::once(root.to_owned())
        .chain(LIVE.iter().map(|name| root.join(name)))
        .map(|path| {
            let (actual, identity) = directory(&path)?;
            if actual != mount {
                return Err(uncertain("the ledger directories do not share one mount"));
            }
            Ok(identity)
        })
        .collect()
}

fn directory(path: &Path) -> Result<(u64, Directory)> {
    let needed = StatxFlags::INO | StatxFlags::BTIME | StatxFlags::MNT_ID;
    let stat = statx(CWD, path, AtFlags::SYMLINK_NOFOLLOW, needed).map_err(|e| {
        uncertain(&format!(
            "{} has no verified directory identity: {e}",
            path.display()
        ))
    })?;
    if stat.stx_mask & needed.bits() != needed.bits() || stat.stx_ino == 0 {
        return Err(uncertain(&format!(
            "{} has no verified inode, birth time or mount ID",
            path.display()
        )));
    }
    Ok((
        stat.stx_mnt_id,
        Directory {
            inode: stat.stx_ino,
            birth_seconds: stat.stx_btime.tv_sec,
            birth_nanos: stat.stx_btime.tv_nsec,
        },
    ))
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

pub(in crate::store) fn backing(path: &Path) -> Result<Filesystem> {
    let (mount, _) = directory(path)?;
    filesystem(path, mount)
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
