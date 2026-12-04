//! The exact trace events that showed Cargo replace an old dependency fingerprint.

use super::invalid;
use rustix::fs::{FileType, Statx, StatxFlags};
use std::{
    io,
    path::{Path, PathBuf},
};

mod version;

pub use version::CargoArtifactVersion;

type Call = (u64, u32);

const UNIQUE_MOUNT: StatxFlags = StatxFlags::from_bits_retain(nix::libc::STATX_MNT_ID_UNIQUE);
const FIELDS: StatxFlags = UNIQUE_MOUNT
    .union(StatxFlags::TYPE)
    .union(StatxFlags::INO)
    .union(StatxFlags::BTIME)
    .union(StatxFlags::NLINK);

/// Identity of an exact regular, single-link fingerprint from the pre-launch artifact snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CargoFingerprintIdentity {
    mount: u64,
    device: (u32, u32),
    inode: u64,
    birth_ns: i64,
}

impl CargoFingerprintIdentity {
    pub fn new(
        mount: u64,
        device: (u32, u32),
        inode: u64,
        birth_ns: i64,
        links: u32,
    ) -> Option<Self> {
        (mount != 0 && inode != 0 && links == 1).then_some(Self {
            mount,
            device,
            inode,
            birth_ns,
        })
    }

    #[cfg(test)]
    pub(crate) fn read(root: &Path, path: &Path) -> io::Result<Self> {
        Ok(CargoArtifactVersion::read(root, path)?.identity())
    }

    fn from_statx(stat: &Statx) -> io::Result<Self> {
        if stat.stx_mask & FIELDS.bits() != FIELDS.bits()
            || FileType::from_raw_mode(u32::from(stat.stx_mode)) != FileType::RegularFile
        {
            return Err(invalid());
        }
        Self::new(
            stat.stx_mnt_id,
            (stat.stx_dev_major, stat.stx_dev_minor),
            stat.stx_ino,
            version::nanos(stat.stx_btime)?,
            stat.stx_nlink,
        )
        .ok_or_else(invalid)
    }

    pub(crate) fn same_mount(self, after: Self) -> bool {
        self.mount == after.mount && self.device == after.device
    }

    pub(crate) fn matches_inode(self, device: (u32, u32), inode: u64, birth_ns: i64) -> bool {
        (self.device, self.inode, self.birth_ns) == (device, inode, birth_ns)
    }
}

/// A verified replacement of the exact name in a closed trace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CargoFingerprintReplacement {
    /// Cargo truncated the file and wrote through the descriptor returned by this open.
    Truncate { open: Call },
    /// Cargo moved a regular file it created and wrote onto the old name.
    Rename { source: Call, rename: Call },
    /// Cargo unlinked an unread fingerprint, then created it again and wrote through this open.
    UnlinkRecreate { unlink: Call, open: Call },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FingerprintKind {
    File,
    InvokedTimestamp,
}

impl FingerprintKind {
    pub(crate) fn of(path: &Path) -> Self {
        if path
            .file_name()
            .is_some_and(|name| name == "invoked.timestamp")
        {
            Self::InvokedTimestamp
        } else {
            Self::File
        }
    }
}

/// The old read opens and replacement of one exact Cargo fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CargoFingerprintRewrite {
    pub(crate) path: PathBuf,
    pub(crate) old_reads: Vec<Call>,
    pub(crate) new_reads: Vec<Call>,
    pub(crate) replacement: CargoFingerprintReplacement,
    pub(crate) kind: FingerprintKind,
    pub(crate) writes: Vec<Call>,
    pub(crate) before: CargoFingerprintIdentity,
    pub(crate) after: CargoArtifactVersion,
    pub(crate) overwrite_calls: Option<Vec<Call>>,
}

impl CargoFingerprintRewrite {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn old_reads(&self) -> &[(u64, u32)] {
        &self.old_reads
    }

    pub fn new_reads(&self) -> &[(u64, u32)] {
        &self.new_reads
    }

    /// All direct successful truncating opens of this exact destination.
    pub fn truncating_opens(&self) -> &[(u64, u32)] {
        &self.writes
    }

    pub fn before(&self) -> CargoFingerprintIdentity {
        self.before
    }

    pub fn after(&self) -> CargoFingerprintIdentity {
        self.after.identity()
    }

    /// The rooted regular file observed after the closed trace and its processes retired.
    pub fn retired(&self) -> CargoArtifactVersion {
        self.after
    }

    /// The exact retained destination calls for an overwrite with no old-content read.
    /// The caller must independently prove that a rebuilt unit owns this artifact.
    pub fn overwrite_calls(&self) -> Option<&[(u64, u32)]> {
        self.overwrite_calls.as_deref()
    }

    /// Compares the rooted file read by the consumer to the version the recorder retired.
    pub fn matches_retired(&self, version: CargoArtifactVersion) -> bool {
        self.after == version
    }

    /// Whether the trace proved a verified Cargo write to the unit's invocation marker.
    pub fn is_invoked_timestamp(&self) -> bool {
        self.kind == FingerprintKind::InvokedTimestamp
    }

    pub fn replacement(&self) -> CargoFingerprintReplacement {
        self.replacement
    }

    /// Applies a child log's order offset when its queries are joined into a unit log.
    pub fn shift_orders(&mut self, offset: u64) -> Option<()> {
        self.map_orders(|order| order.checked_add(offset))
    }

    pub(crate) fn map_orders(&mut self, f: impl Fn(u64) -> Option<u64>) -> Option<()> {
        let calls = match &mut self.replacement {
            CargoFingerprintReplacement::Truncate { open } => [Some(open), None],
            CargoFingerprintReplacement::Rename { source, rename } => [Some(source), Some(rename)],
            CargoFingerprintReplacement::UnlinkRecreate { unlink, open } => {
                [Some(unlink), Some(open)]
            }
        };
        for (order, _) in self
            .old_reads
            .iter_mut()
            .chain(&mut self.new_reads)
            .chain(&mut self.writes)
            .chain(self.overwrite_calls.iter_mut().flatten())
            .chain(calls.into_iter().flatten())
        {
            *order = f(*order)?;
        }
        Some(())
    }

    pub(crate) fn retained_bytes(&self) -> Option<usize> {
        self.old_reads
            .capacity()
            .checked_add(self.new_reads.capacity())?
            .checked_add(self.writes.capacity())?
            .checked_add(self.overwrite_calls.as_ref().map_or(0, Vec::capacity))?
            .checked_mul(size_of::<Call>())?
            .checked_add(self.path.capacity())
    }
}
