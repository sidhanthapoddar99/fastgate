//! Files that a process writes through a map, such as the `-shm` file of an SQLite database. A write
//! there has no way to fail: when the disk has no block for it, the system ends the process with
//! SIGBUS. So whoever is about to open such a file asks first.

use std::io;
use std::path::Path;

/// Why no file in `folder` may be written through a map now. `None` when nothing speaks against it,
/// and when nobody can tell. It looks once, so a disk that fills up after that is not seen.
///
/// A file that has its whole size can still need a block: btrfs puts every write in a new one. A
/// filesystem that writes the block that the file has is no reason, however full it is.
#[cfg(target_os = "linux")]
pub fn refused(folder: &Path) -> Option<io::Error> {
    let disk = rustix::fs::statfs(folder).ok()?;
    let block = u64::try_from(disk.f_bsize).unwrap_or(0);
    let free = disk.f_bavail.saturating_mul(block);
    no_room(i128::from(disk.f_type), free).then(|| io::ErrorKind::StorageFull.into())
}

/// No other system is known to end a process for this.
#[cfg(not(target_os = "linux"))]
pub fn refused(_: &Path) -> Option<io::Error> {
    None
}

/// Whether a write through a map could find no block on a filesystem of the type `kind` with `free`
/// bytes left.
#[cfg(target_os = "linux")]
fn no_room(kind: i128, free: u64) -> bool {
    const BTRFS: i128 = 0x9123_683E;
    // A process that opened such a file with 100 KiB left was ended, and with 160 KiB none was.
    const LEAST: u64 = 256 << 10;
    kind == BTRFS && free < LEAST
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_disk_that_writes_every_block_anew_refuses() {
        let (btrfs, ext4) = (0x9123_683E, 0xEF53);
        assert!(no_room(btrfs, 0));
        assert!(no_room(btrfs, 100 << 10));
        assert!(!no_room(btrfs, 3 << 20));
        assert!(!no_room(btrfs, 256 << 10));
        assert!(!no_room(ext4, 0));
    }

    #[test]
    fn a_folder_that_nobody_can_ask_refuses_nothing() {
        assert!(refused(Path::new("/nowhere/at/all")).is_none());
    }
}
