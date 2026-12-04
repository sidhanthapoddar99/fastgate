//! The settled regular-file version observed after the Cargo trace retires.

use super::{CargoFingerprintIdentity, FIELDS};
use crate::cargo::{LINKS, PATH, directory, invalid};
use rustix::fs::{self, AtFlags, Mode, ResolveFlags, StatxFlags, StatxTimestamp};
use std::{io, path::Path};

const VERSION_FIELDS: StatxFlags = FIELDS
    .union(StatxFlags::SIZE)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::CTIME)
    .union(StatxFlags::MODE)
    .union(StatxFlags::UID)
    .union(StatxFlags::GID);

/// The identity and metadata of a single-link regular file. The caller's version must come
/// from the same rooted read that supplied the bytes being credited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CargoArtifactVersion {
    identity: CargoFingerprintIdentity,
    size: u64,
    modified_ns: i64,
    changed_ns: i64,
    mode: u32,
    uid: u32,
    gid: u32,
}

impl CargoArtifactVersion {
    pub fn new(
        identity: CargoFingerprintIdentity,
        size: u64,
        modified_ns: i64,
        changed_ns: i64,
        mode: u32,
        uid: u32,
        gid: u32,
    ) -> Self {
        Self {
            identity,
            size,
            modified_ns,
            changed_ns,
            mode,
            uid,
            gid,
        }
    }

    pub fn identity(self) -> CargoFingerprintIdentity {
        self.identity
    }

    pub(crate) fn size(self) -> u64 {
        self.size
    }

    pub(crate) fn read(root: &Path, path: &Path) -> io::Result<Self> {
        let relative = path.strip_prefix(root).map_err(|_| invalid())?;
        let parent = directory(root)?;
        let flags = LINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV;
        let fd = fs::openat2(&parent, relative, PATH, Mode::empty(), flags)?;
        let stat = fs::statx(fd, "", AtFlags::EMPTY_PATH, VERSION_FIELDS)?;
        Self::from_statx(&stat)
    }

    pub(crate) fn from_statx(stat: &fs::Statx) -> io::Result<Self> {
        if stat.stx_mask & VERSION_FIELDS.bits() != VERSION_FIELDS.bits() {
            return Err(invalid());
        }
        Ok(Self::new(
            CargoFingerprintIdentity::from_statx(stat)?,
            stat.stx_size,
            nanos(stat.stx_mtime)?,
            nanos(stat.stx_ctime)?,
            u32::from(stat.stx_mode) & 0o7777,
            stat.stx_uid,
            stat.stx_gid,
        ))
    }
}

pub(super) fn nanos(time: StatxTimestamp) -> io::Result<i64> {
    if time.tv_nsec >= 1_000_000_000 {
        return Err(invalid());
    }
    time.tv_sec
        .checked_mul(1_000_000_000)
        .and_then(|sec| sec.checked_add(i64::from(time.tv_nsec)))
        .ok_or_else(invalid)
}
