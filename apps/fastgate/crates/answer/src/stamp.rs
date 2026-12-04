//! The stamp: what `statx` says about one object, in a fixed 80-byte form, and the settled rule.
//!
//! A stamp holds the unique mount ID, the device, the inode, the birth time, the kind and mode, the
//! owner and group, the link count, the size, the modification and change times, and the device
//! number for a character device. The file handle's generation is not in it: no safe binding in the
//! pinned crates gives `name_to_handle_at` or `FS_IOC_GETVERSION`, so the birth time, the inode and
//! the unique mount ID stand in for it.

mod clock;
mod kind;

pub use clock::{Coarse, Moment};
pub use kind::Kind;

use crate::Refused;
use fastgate_tree::{Meta, StableDirectory};
use rustix::fd::AsFd;
use rustix::fs::{AtFlags, Statx, StatxFlags, StatxTimestamp, statx};
use std::fmt;

/// The bytes of a stamp.
pub const STAMP_LEN: usize = 80;

/// The kernel's `STATX_MNT_ID_UNIQUE`, Linux 6.8: a mount ID never reused while the system runs.
const UNIQUE_MOUNT: StatxFlags = StatxFlags::from_bits_retain(0x4000);

const FIELDS: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::MODE)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::UID)
    .union(StatxFlags::GID)
    .union(StatxFlags::INO)
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BTIME)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::CTIME)
    .union(UNIQUE_MOUNT);

/// A ctime with no sub-microsecond part may come from a file system that keeps coarse times, so
/// it is settled only once the clock is this far past it.
const COARSE_MARGIN: i64 = 2_000_000_000;

// Where each field sits, little-endian. The device number is zeroed for other kinds.
const MOUNT: usize = 0;
const DEV_MAJOR: usize = 8;
const DEV_MINOR: usize = 12;
const INODE: usize = 16;
const SIZE: usize = 24;
const BORN: usize = 32;
const MODIFIED: usize = 40;
const CHANGED: usize = 48;
const MODE: usize = 56;
const UID: usize = 60;
const GID: usize = 64;
const LINKS: usize = 68;
const RDEV_MAJOR: usize = 72;
const RDEV_MINOR: usize = 76;

/// One object's stamp. Equal stamps on a settled object mean the object did not change between
/// the two observations.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stamp {
    bytes: [u8; STAMP_LEN],
    kind: Kind,
}

impl Stamp {
    /// The stamp of an open file or directory.
    pub fn of(object: impl AsFd) -> Result<Self, Refused> {
        let stat = statx(object, "", AtFlags::EMPTY_PATH, FIELDS).map_err(Refused::Errno)?;
        Self::from_statx(&stat)
    }

    /// The stamp of an open object that must lie on the mount whose unique ID is `mount`.
    pub(crate) fn of_on(object: impl AsFd, mount: u64) -> Result<Self, Refused> {
        let stat = statx(object, "", AtFlags::EMPTY_PATH, FIELDS).map_err(Refused::Errno)?;
        Self::on(&stat, mount)
    }

    /// The stamp of `name` in `dir`, not following a link in `name`, which must lie on the mount
    /// whose unique ID is `mount`.
    pub(crate) fn at_on(dir: impl AsFd, name: &[u8], mount: u64) -> Result<Self, Refused> {
        #[cfg(test)]
        crate::touched::record(name);
        let stat = statx(dir, name, AtFlags::SYMLINK_NOFOLLOW, FIELDS).map_err(Refused::Errno)?;
        Self::on(&stat, mount)
    }

    /// The mount is compared first, so an object on another mount is a crossing even when that
    /// file system cannot give a whole stamp.
    fn on(stat: &Statx, mount: u64) -> Result<Self, Refused> {
        if stat.stx_mask & UNIQUE_MOUNT.bits() != 0 && stat.stx_mnt_id != mount {
            return Err(Refused::Crossed);
        }
        Self::from_statx(stat)
    }

    fn from_statx(stat: &Statx) -> Result<Self, Refused> {
        if stat.stx_mask & FIELDS.bits() != FIELDS.bits() || stat.stx_mnt_id == 0 {
            return Err(Refused::Incomplete);
        }
        let mode = u32::from(stat.stx_mode);
        let kind = Kind::from_mode(mode).ok_or(Refused::Incomplete)?;
        let mut bytes = [0; STAMP_LEN];
        put(&mut bytes, MOUNT, &stat.stx_mnt_id.to_le_bytes());
        put(&mut bytes, DEV_MAJOR, &stat.stx_dev_major.to_le_bytes());
        put(&mut bytes, DEV_MINOR, &stat.stx_dev_minor.to_le_bytes());
        put(&mut bytes, INODE, &stat.stx_ino.to_le_bytes());
        put(&mut bytes, SIZE, &stat.stx_size.to_le_bytes());
        put(&mut bytes, BORN, &nanos(stat.stx_btime)?.to_le_bytes());
        put(&mut bytes, MODIFIED, &nanos(stat.stx_mtime)?.to_le_bytes());
        put(&mut bytes, CHANGED, &nanos(stat.stx_ctime)?.to_le_bytes());
        put(&mut bytes, MODE, &mode.to_le_bytes());
        put(&mut bytes, UID, &stat.stx_uid.to_le_bytes());
        put(&mut bytes, GID, &stat.stx_gid.to_le_bytes());
        put(&mut bytes, LINKS, &stat.stx_nlink.to_le_bytes());
        if kind == Kind::CharDevice {
            put(&mut bytes, RDEV_MAJOR, &stat.stx_rdev_major.to_le_bytes());
            put(&mut bytes, RDEV_MINOR, &stat.stx_rdev_minor.to_le_bytes());
        }
        Ok(Self { bytes, kind })
    }

    /// The stamp these bytes hold. Device-number bytes must be zero for other kinds.
    pub fn from_bytes(bytes: &[u8; STAMP_LEN]) -> Option<Self> {
        let stamp = Self {
            bytes: *bytes,
            kind: Kind::File,
        };
        let kind = Kind::from_mode(stamp.u32_at(MODE))?;
        let valid_device = kind == Kind::CharDevice || stamp.u64_at(RDEV_MAJOR) == 0;
        if stamp.mount() == 0 || !valid_device {
            return None;
        }
        Some(Self { kind, ..stamp })
    }

    pub fn to_bytes(&self) -> [u8; STAMP_LEN] {
        self.bytes
    }

    /// Whether the clock sample `at` had passed this stamp's ctime. From then on, any change to
    /// the object sets a ctime later than this one, so an equal stamp means no change.
    pub fn settled(&self, at: Coarse) -> bool {
        let changed = self.changed();
        let margin = if changed % 1000 == 0 {
            COARSE_MARGIN
        } else {
            0
        };
        changed
            .checked_add(margin)
            .is_some_and(|edge| at.nanos() > edge)
    }

    /// The mount's unique ID.
    pub fn mount(&self) -> u64 {
        self.u64_at(MOUNT)
    }

    /// The device's major and minor numbers.
    pub fn device(&self) -> (u32, u32) {
        (self.u32_at(DEV_MAJOR), self.u32_at(DEV_MINOR))
    }

    /// The character device's kernel major and minor numbers.
    pub fn rdev(&self) -> Option<(u32, u32)> {
        (self.kind() == Kind::CharDevice)
            .then(|| (self.u32_at(RDEV_MAJOR), self.u32_at(RDEV_MINOR)))
    }

    /// Compares a character device's identity and permissions for warm answers.
    pub fn same_character_device(&self, other: &Self) -> bool {
        self.rdev()
            .is_some_and(|number| other.rdev() == Some(number))
            && self.mode() == other.mode()
            && self.uid() == other.uid()
            && self.gid() == other.gid()
            && self.mount() == other.mount()
            && self.links() != 0
            && self.links() == other.links()
    }

    pub fn inode(&self) -> u64 {
        self.u64_at(INODE)
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The directory fields left unchanged by creating or removing its children.
    pub fn stable_directory(&self) -> Option<StableDirectory> {
        (self.kind() == Kind::Directory).then(|| StableDirectory {
            device: self.device(),
            inode: self.inode(),
            meta: Meta {
                mode: self.mode() as u16,
                uid: self.uid(),
                gid: self.gid(),
            },
        })
    }

    /// Checks that separate pins stayed on the same directory, ignoring entry churn.
    pub fn same_stable_directory(&self, other: &Self) -> bool {
        self.mount() == other.mount()
            && self.born() == other.born()
            && self
                .stable_directory()
                .is_some_and(|directory| Some(directory) == other.stable_directory())
    }

    /// The permission bits, set-ID and sticky bits included, without the type bits.
    pub fn mode(&self) -> u32 {
        self.u32_at(MODE) & 0o7777
    }

    pub fn uid(&self) -> u32 {
        self.u32_at(UID)
    }

    pub fn gid(&self) -> u32 {
        self.u32_at(GID)
    }

    pub fn links(&self) -> u32 {
        self.u32_at(LINKS)
    }

    pub fn size(&self) -> u64 {
        self.u64_at(SIZE)
    }

    /// The birth time, in nanoseconds since the epoch.
    pub fn born(&self) -> i64 {
        self.i64_at(BORN)
    }

    /// The modification time, in nanoseconds since the epoch.
    pub fn modified(&self) -> i64 {
        self.i64_at(MODIFIED)
    }

    /// The change time, in nanoseconds since the epoch.
    pub fn changed(&self) -> i64 {
        self.i64_at(CHANGED)
    }

    fn field<const N: usize>(&self, at: usize) -> [u8; N] {
        let mut out = [0; N];
        out.copy_from_slice(&self.bytes[at..at + N]);
        out
    }

    fn u32_at(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.field(at))
    }

    fn u64_at(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.field(at))
    }

    fn i64_at(&self, at: usize) -> i64 {
        i64::from_le_bytes(self.field(at))
    }
}

impl fmt::Debug for Stamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stamp")
            .field("mount", &self.mount())
            .field("device", &self.device())
            .field("inode", &self.inode())
            .field("kind", &self.kind)
            .field("rdev", &self.rdev())
            .field("mode", &format_args!("{:o}", self.mode()))
            .field("uid", &self.uid())
            .field("gid", &self.gid())
            .field("links", &self.links())
            .field("size", &self.size())
            .field("born", &self.born())
            .field("modified", &self.modified())
            .field("changed", &self.changed())
            .finish()
    }
}

fn put(bytes: &mut [u8; STAMP_LEN], at: usize, field: &[u8]) {
    bytes[at..at + field.len()].copy_from_slice(field);
}

fn nanos(time: StatxTimestamp) -> Result<i64, Refused> {
    if time.tv_nsec >= 1_000_000_000 {
        return Err(Refused::Incomplete);
    }
    time.tv_sec
        .checked_mul(1_000_000_000)
        .and_then(|seconds| seconds.checked_add(time.tv_nsec.into()))
        .ok_or(Refused::Incomplete)
}

#[cfg(test)]
mod tests;
