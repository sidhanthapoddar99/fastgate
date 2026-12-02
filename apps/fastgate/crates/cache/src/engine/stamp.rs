use rustix::fs::{AtFlags, FileType, Statx, StatxFlags, StatxTimestamp, statx};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufRead, BufReader},
};

// The kernel's STATX_MNT_ID_UNIQUE flag, introduced in Linux 6.8.
const UNIQUE_MOUNT: StatxFlags = StatxFlags::from_bits_retain(0x4000);

const IDENTITY: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::MODE)
    .union(StatxFlags::INO)
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BTIME)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::CTIME)
    .union(UNIQUE_MOUNT);

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Stamp {
    pub key: [u8; 32],
    changed_ns: i64,
}

impl Stamp {
    pub fn read(image: &File) -> Option<Self> {
        let stat = statx(image, "", AtFlags::EMPTY_PATH, IDENTITY).ok()?;
        Self::from_stat(&stat)
    }

    fn from_stat(stat: &Statx) -> Option<Self> {
        if stat.stx_mask & IDENTITY.bits() != IDENTITY.bits()
            || FileType::from_raw_mode(stat.stx_mode.into()) != FileType::RegularFile
            || stat.stx_ino == 0
            || stat.stx_mnt_id == 0
        {
            return None;
        }
        let changed_ns = timestamp(stat.stx_ctime)?;
        let mut hash = Sha256::new();
        hash.update(b"fast-gate running image stamp v1");
        for value in [
            stat.stx_mnt_id,
            stat.stx_dev_major.into(),
            stat.stx_dev_minor.into(),
            stat.stx_ino,
            stat.stx_mode.into(),
            stat.stx_size,
        ] {
            hash.update(value.to_le_bytes());
        }
        for time in [
            timestamp(stat.stx_btime)?,
            timestamp(stat.stx_mtime)?,
            changed_ns,
        ] {
            hash.update(time.to_le_bytes());
        }
        Some(Self {
            key: hash.finalize().into(),
            changed_ns,
        })
    }

    pub fn settled(&self, coarse: i64) -> bool {
        // Without a sub-microsecond ctime, allow two seconds for coarse filesystem stamps.
        let extra = if self.changed_ns % 1000 == 0 {
            2_000_000_000
        } else {
            0
        };
        self.changed_ns
            .checked_add(extra)
            .is_some_and(|edge| coarse > edge)
    }
}

fn timestamp(time: StatxTimestamp) -> Option<i64> {
    if time.tv_nsec >= 1_000_000_000 {
        return None;
    }
    time.tv_sec
        .checked_mul(1_000_000_000)?
        .checked_add(time.tv_nsec.into())
}

pub(super) fn on_ext4(image: &File) -> bool {
    let Ok(mount) = statx(image, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID) else {
        return false;
    };
    if mount.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return false;
    }
    File::open("/proc/self/mountinfo")
        .is_ok_and(|table| ext4_mount(mount.stx_mnt_id, BufReader::new(table)))
}

fn ext4_mount(mount: u64, mut table: impl BufRead) -> bool {
    let id = format!("{mount} ");
    let mut line = Vec::new();
    loop {
        line.clear();
        match table.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return false,
            Ok(_) if line.starts_with(id.as_bytes()) => {
                return line
                    .windows(3)
                    .position(|field| field == b" - ")
                    .is_some_and(|offset| line[offset + 3..].starts_with(b"ext4 "));
            }
            Ok(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filesystem_kind_must_come_from_the_images_mount() {
        let mounts = b"11 1 0:3 / /good rw - ext4 dev rw\n12 1 0:4 / /else rw - 9p dev rw\n";
        assert!(ext4_mount(11, &mounts[..]));
        assert!(!ext4_mount(12, &mounts[..]));
        assert!(!ext4_mount(1, &mounts[..]));
    }

    #[test]
    fn every_identity_field_distinguishes_a_stamp() {
        let image = File::open("/proc/self/exe").unwrap();
        let Ok(original) = statx(&image, "", AtFlags::EMPTY_PATH, IDENTITY) else {
            return;
        };
        let Some(stamp) = Stamp::from_stat(&original) else {
            return;
        };
        let edits: [fn(&mut Statx); 9] = [
            |s| s.stx_mnt_id ^= 1,
            |s| s.stx_dev_major ^= 1,
            |s| s.stx_dev_minor ^= 1,
            |s| s.stx_ino ^= 1,
            |s| s.stx_mode ^= 0o1,
            |s| s.stx_size ^= 1,
            |s| s.stx_btime.tv_sec -= 1,
            |s| s.stx_mtime.tv_sec -= 1,
            |s| s.stx_ctime.tv_sec -= 1,
        ];
        for edit in edits {
            let mut other = original;
            edit(&mut other);
            assert_ne!(Stamp::from_stat(&other).as_ref(), Some(&stamp));
        }
        let mut unavailable = original;
        unavailable.stx_mask &= !StatxFlags::BTIME.bits();
        assert_eq!(Stamp::from_stat(&unavailable), None);
    }

    #[test]
    fn ctime_must_be_past_the_filesystem_tick() {
        let precise = Stamp {
            key: [0; 32],
            changed_ns: 5001,
        };
        assert!(!precise.settled(5001));
        assert!(precise.settled(5002));
        let coarse = Stamp {
            key: [0; 32],
            changed_ns: 5000,
        };
        assert!(!coarse.settled(2_000_005_000));
        assert!(coarse.settled(2_000_005_001));
    }
}
