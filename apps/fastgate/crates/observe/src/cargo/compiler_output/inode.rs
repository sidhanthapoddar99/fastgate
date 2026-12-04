//! Complete statx fields from a compiler-owned descriptor or its published destination.

use crate::cargo::{LINKS, PATH, RetiredOutput, directory, invalid};
use crate::trace::split_fields;
use crate::{CargoArtifactVersion, CargoFingerprintIdentity};
use rustix::fs::{self, AtFlags, FileType, Mode, ResolveFlags, Statx, StatxFlags, StatxTimestamp};
use std::{io, path::Path};

const UNIQUE: StatxFlags = StatxFlags::from_bits_retain(nix::libc::STATX_MNT_ID_UNIQUE);
const FILE_FIELDS: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::INO)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::BTIME)
    .union(StatxFlags::SIZE)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::CTIME);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Inode {
    device: (u32, u32),
    inode: u64,
    mount: u64,
    birth: i64,
    size: u64,
    modified: i64,
    changed: i64,
}

impl Inode {
    pub fn decode(text: &str) -> Option<Self> {
        let body = split_fields(text.strip_prefix('{')?.strip_suffix('}')?)?;
        let field = |name: &str| {
            body.iter().find_map(|part| {
                let (key, value) = part.split_once('=')?;
                (key == name).then_some(value)
            })
        };
        let mask = field("stx_mask")?;
        let mode = field("stx_mode")?;
        if !complete_mask(mask)
            || !(mode == "S_IFREG" || mode.starts_with("S_IFREG|"))
            || number(field("stx_nlink")?)? != 1
        {
            return None;
        }
        Some(Self {
            device: (
                number(field("stx_dev_major")?)?.try_into().ok()?,
                number(field("stx_dev_minor")?)?.try_into().ok()?,
            ),
            inode: number(field("stx_ino")?)?,
            mount: number(field("stx_mnt_id")?)?,
            birth: timestamp(field("stx_btime")?)?,
            size: number(field("stx_size")?)?,
            modified: timestamp(field("stx_mtime")?)?,
            changed: timestamp(field("stx_ctime")?)?,
        })
    }

    pub fn agrees(self, other: Self, destination: bool) -> bool {
        self.agrees_identity(other)
            && self.modified == other.modified
            && (!destination || self.changed == other.changed)
    }

    pub fn agrees_identity(self, other: Self) -> bool {
        self.device == other.device
            && self.inode == other.inode
            && self.mount == other.mount
            && self.birth == other.birth
            && self.size == other.size
    }

    pub fn retire(root: &Path, path: &Path, temporary: &Path) -> io::Result<(Self, RetiredOutput)> {
        let relative = path.strip_prefix(root).map_err(|_| invalid())?;
        let removed = temporary.strip_prefix(root).map_err(|_| invalid())?;
        let parent = directory(root)?;
        let flags = LINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV;
        if !matches!(
            fs::openat2(&parent, removed, PATH, Mode::empty(), flags),
            Err(rustix::io::Errno::NOENT)
        ) {
            return Err(invalid());
        }
        let fd = fs::openat2(&parent, relative, PATH, Mode::empty(), flags)?;
        let read = |mount| fs::statx(&fd, "", AtFlags::EMPTY_PATH, FILE_FIELDS | mount);
        let legacy = Self::from_statx(&read(StatxFlags::MNT_ID)?, StatxFlags::MNT_ID)?;
        let file = read(UNIQUE | StatxFlags::MODE | StatxFlags::UID | StatxFlags::GID)?;
        let unique = Self::from_statx(&file, UNIQUE)?;
        let version = CargoArtifactVersion::from_statx(&file)?;
        if !legacy.agrees(
            Self {
                mount: legacy.mount,
                ..unique
            },
            true,
        ) {
            return Err(invalid());
        }
        Ok((
            legacy,
            RetiredOutput {
                version,
                size: unique.size,
                modified: unique.modified,
                changed: unique.changed,
            },
        ))
    }

    pub fn matches(self, identity: CargoFingerprintIdentity) -> bool {
        identity.matches_inode(self.device, self.inode, self.birth)
    }

    pub fn empty(self) -> bool {
        self.size == 0
    }

    fn from_statx(stat: &Statx, mount: StatxFlags) -> io::Result<Self> {
        let mask = FILE_FIELDS | mount;
        if stat.stx_mask & mask.bits() != mask.bits()
            || stat.stx_nlink != 1
            || FileType::from_raw_mode(u32::from(stat.stx_mode)) != FileType::RegularFile
        {
            return Err(invalid());
        }
        let time = |value: StatxTimestamp| nanos(value.tv_sec, value.tv_nsec).ok_or_else(invalid);
        Ok(Self {
            device: (stat.stx_dev_major, stat.stx_dev_minor),
            inode: stat.stx_ino,
            mount: stat.stx_mnt_id,
            birth: time(stat.stx_btime)?,
            size: stat.stx_size,
            modified: time(stat.stx_mtime)?,
            changed: time(stat.stx_ctime)?,
        })
    }
}

fn complete_mask(mask: &str) -> bool {
    let has = |flag| mask.split('|').any(|bit| bit == flag);
    has("STATX_MNT_ID")
        && (has("STATX_ALL")
            || has("STATX_BTIME")
                && (has("STATX_BASIC_STATS")
                    || [
                        "STATX_TYPE",
                        "STATX_INO",
                        "STATX_NLINK",
                        "STATX_SIZE",
                        "STATX_MTIME",
                        "STATX_CTIME",
                    ]
                    .into_iter()
                    .all(has)))
}

fn number(text: &str) -> Option<u64> {
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

fn timestamp(text: &str) -> Option<i64> {
    let (fields, _) = text.strip_prefix('{')?.split_once('}')?;
    let (sec, subsec) = fields.split_once(", ")?;
    nanos(
        sec.strip_prefix("tv_sec=")?.parse().ok()?,
        subsec.strip_prefix("tv_nsec=")?.parse().ok()?,
    )
}

fn nanos(sec: i64, nanos: u32) -> Option<i64> {
    if nanos >= 1_000_000_000 {
        return None;
    }
    sec.checked_mul(1_000_000_000)?
        .checked_add(i64::from(nanos))
}
