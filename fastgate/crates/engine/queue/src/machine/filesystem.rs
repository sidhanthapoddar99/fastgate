//! Proving that the folder that holds the queue is on a local filesystem, before the queue relies
//! on file locks and on the boot or process identities recorded there. It also holds the queue's
//! folder steps that differ by platform: who owns a folder, and how a new format moves into place.

use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::Path;

/// Proves `dir` local before any operation that relies on boot IDs or file locks. On Linux the
/// type of the folder's own mount decides; elsewhere the platform's own local flag does.
pub(crate) fn prove_local(dir: &Path) -> fastgate_diag::Result<()> {
    local(dir).map_err(|cause| {
        Diagnostic::error(&code::NETWORK_FS, format!("{}: {cause}", dir.display())).boxed()
    })
}

#[cfg(target_os = "linux")]
fn local(dir: &Path) -> Result<(), String> {
    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

    let mount = statx(CWD, dir, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID)
        .map_err(|e| format!("its mount ID could not be read: {e}"))?;
    if mount.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err("its mount ID is unavailable".into());
    }
    // A network filesystem can report the backing store's magic. Use the kernel's
    // mount type for this directory's own mount ID.
    let table = std::fs::File::open("/proc/self/mountinfo")
        .map_err(|e| format!("the mount table could not be opened: {e}"))?;
    require_local_mount(mount.stx_mnt_id, std::io::BufReader::new(table))
}

/// The filesystem types allowed to hold the machine queue.
#[cfg(target_os = "linux")]
const LOCAL_FS: [&[u8]; 6] = [b"ext4", b"xfs", b"btrfs", b"tmpfs", b"f2fs", b"bcachefs"];

/// Judges the type of the mount with the ID `mount` in the kernel's mount table.
#[cfg(target_os = "linux")]
fn require_local_mount(mount: u64, mut table: impl std::io::BufRead) -> Result<(), String> {
    let id = format!("{mount} ");
    let mut line = Vec::new();
    while !line.starts_with(id.as_bytes()) {
        line.clear();
        let read = table.read_until(b'\n', &mut line);
        if read.map_err(|e| format!("the mount table could not be read: {e}"))? == 0 {
            return Err("its mount ID is missing from the mount table".into());
        }
    }
    // The type follows the separator, and the mount's source follows the type.
    let separator = line.windows(3).position(|field| field == b" - ");
    let kind = separator
        .and_then(|at| {
            let mut fields = line[at + 3..].split(|&byte| byte == b' ');
            let kind = fields.next()?;
            (!kind.is_empty() && fields.next().is_some()).then_some(kind)
        })
        .ok_or("its mount entry has no filesystem type")?;
    if kind == b"zfs" {
        return Err("filesystem type zfs is not supported for the queue store".into());
    }
    if !LOCAL_FS.contains(&kind) {
        let kind = String::from_utf8_lossy(kind);
        return Err(format!("filesystem type {kind} is not proven local"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn local(dir: &Path) -> Result<(), String> {
    let stat =
        rustix::fs::statfs(dir).map_err(|e| format!("its filesystem could not be read: {e}"))?;
    // MNT_LOCAL: the kernel marks a filesystem whose storage is on this machine.
    const MNT_LOCAL: u32 = 0x0000_1000;
    if stat.f_flags & MNT_LOCAL == 0 {
        return Err("its filesystem is not marked local".into());
    }
    Ok(())
}

/// A fixed drive is local; a network share, a removable drive or a RAM disk is not proved so.
#[cfg(windows)]
fn local(dir: &Path) -> Result<(), String> {
    use std::path::{Component, Prefix};
    let root = match dir.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                format!("{}:\\", char::from(letter))
            }
            _ => return Err("it is not on a drive letter".into()),
        },
        _ => return Err("it has no drive".into()),
    };
    match winsafe::GetDriveType(Some(&root)) {
        winsafe::co::DRIVE::FIXED => Ok(()),
        _ => Err(format!("drive {root} is not a fixed local drive")),
    }
}

/// Moves the built format folder `tmp` to `root`, both in `live`, never over one there. One
/// another process put there first is kept, and is as good.
#[cfg(unix)]
pub(crate) fn rename_format(live: &Path, tmp: &Path, root: &Path) -> std::io::Result<()> {
    let _ = live;
    match rustix::fs::renameat_with(
        rustix::fs::CWD,
        tmp,
        rustix::fs::CWD,
        root,
        rustix::fs::RenameFlags::NOREPLACE,
    ) {
        Ok(()) | Err(rustix::io::Errno::EXIST | rustix::io::Errno::NOTEMPTY) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Moves the built format folder `tmp` to `root`, both in `live`, never over one there. One
/// another process put there first is kept, and is as good.
#[cfg(windows)]
pub(crate) fn rename_format(live: &Path, tmp: &Path, root: &Path) -> std::io::Result<()> {
    let name = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .ok_or_else(|| std::io::Error::other("the folder name is not Unicode"))
    };
    let dir = fastgate_base::fs::dir::Dir::open(live)?;
    match dir.rename_new(&name(tmp)?, &name(root)?) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// Whether `meta` is of a folder this user owns. On Windows the folder sits under the user's own
/// profile, whose access list keeps other users out; the check there is that it is a plain folder,
/// not a junction or other reparse point that could lead elsewhere.
pub(crate) fn own_folder(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.uid() == rustix::process::geteuid().as_raw()
    }
    #[cfg(windows)]
    {
        fastgate_base::fs::windows_rules::plain_folder(
            std::os::windows::fs::MetadataExt::file_attributes(meta),
        )
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_queue_refuses_a_9p_mount_by_its_own_mount_id() {
        let table = b"10 1 0:5 / /backing rw - xfs /dev/part1 rw\n\
                      11 1 0:6 / /queue rw - 9p export rw\n";
        let error =
            require_local_mount(11, &table[..]).expect_err("the queue mount ID points to 9p");
        assert!(error.contains("9p"), "{error}");
        require_local_mount(10, &table[..]).expect("XFS mount");
    }

    #[test]
    fn the_queue_refuses_zfs_at_the_mount_check() {
        let table = b"10 1 0:5 / / rw - ext4 /dev/part1 rw\n\
                      11 10 0:6 / /queue rw - zfs pool/queue rw\n";
        let error =
            require_local_mount(11, &table[..]).expect_err("a ZFS dataset cannot hold the queue");
        assert!(
            error.contains("filesystem type zfs is not supported"),
            "{error}"
        );
    }

    #[test]
    fn only_the_listed_mount_types_can_hold_the_queue() {
        for kind in ["ext4", "xfs", "btrfs", "tmpfs", "f2fs", "bcachefs"] {
            let table = format!("12 1 0:6 / /path\\040here rw shared:2 - {kind} /dev/part2 rw\n");
            require_local_mount(12, table.as_bytes()).expect("listed kind");
        }
        for kind in ["ext2", "ext3", "nfs", "cifs", "overlay", "unknown"] {
            let table = format!("12 1 0:6 / /tmp rw - {kind} none rw\n");
            let error = require_local_mount(12, table.as_bytes()).expect_err("unlisted kind");
            assert!(
                error.contains(&format!("{kind} is not proven local")),
                "{error}"
            );
        }
        let error = require_local_mount(1, &b""[..]).expect_err("no mount entry");
        assert!(error.contains("missing from the mount table"), "{error}");
        let untyped = require_local_mount(12, &b"12 1 0:6 / /tmp rw - ext4\n"[..]);
        assert!(untyped.is_err_and(|error| error.contains("no filesystem type")));
    }

    #[test]
    fn a_large_mount_table_still_proves_a_local_filesystem() {
        use std::io::{Cursor, Write};

        let mut table = Vec::new();
        for id in 100..25_000 {
            writeln!(
                table,
                "{id} 1 0:6 / /other/path/{id} rw - overlay overlay rw"
            )
            .unwrap();
        }
        assert!(table.len() > 1024 * 1024);
        table.extend_from_slice(b"12 1 0:6 / /queue rw - ext4 /dev/part1 rw\n");
        require_local_mount(12, Cursor::new(table)).expect("ext4 mount");
    }

    #[test]
    fn the_queue_accepts_the_tmpfs_mount_for_shared_memory() {
        prove_local(Path::new("/dev/shm")).expect("shared memory is a tmpfs mount");
    }

    #[test]
    fn the_queue_refuses_a_real_mount_of_an_unlisted_kind() {
        let error = prove_local(Path::new("/proc")).expect_err("procfs cannot hold the ledger");
        assert_eq!((error.code.id, error.exit_code()), ("FG8022", 3));
        assert!(
            error
                .cause
                .contains("filesystem type proc is not proven local"),
            "{error}"
        );
    }
}
