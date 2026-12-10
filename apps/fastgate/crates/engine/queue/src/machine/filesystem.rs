//! Proving that the folder that holds the queue is on a local filesystem, before the queue relies
//! on file locks and on the boot or process identities recorded there. It also holds the queue's
//! folder steps that differ by platform: who owns a folder, and how a new format moves into place.

use fastgate_diag::Diagnostic;
use std::fs::File;
use std::path::Path;

/// Proves `dir` local. On Linux it reads the folder's mount ID and hands it and the kernel's mount
/// table to `check`, which judges the filesystem type. Elsewhere the platform's own local flag
/// decides. `refuse` turns a cause into the caller's error.
pub(crate) fn prove_local(
    dir: &Path,
    check: impl FnOnce(u64, File) -> fastgate_diag::Result<()>,
    refuse: impl Fn(&str) -> Box<Diagnostic>,
) -> fastgate_diag::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

        let mount = statx(CWD, dir, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID)
            .map_err(|e| refuse(&format!("its mount ID could not be read: {e}")))?;
        if mount.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
            return Err(refuse("its mount ID is unavailable"));
        }
        // A network filesystem can report the backing store's magic. Use the kernel's
        // mount type for this directory's own mount ID.
        let table = File::open("/proc/self/mountinfo")
            .map_err(|e| refuse(&format!("the mount table could not be opened: {e}")))?;
        check(mount.stx_mnt_id, table)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = check;
        let stat = rustix::fs::statfs(dir)
            .map_err(|e| refuse(&format!("its filesystem could not be read: {e}")))?;
        // MNT_LOCAL: the kernel marks a filesystem whose storage is on this machine.
        const MNT_LOCAL: u32 = 0x0000_1000;
        if stat.f_flags & MNT_LOCAL == 0 {
            return Err(refuse("its filesystem is not marked local"));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = check;
        windows_local(dir).map_err(|cause| refuse(&cause))
    }
}

/// A fixed drive is local; a network share, a removable drive or a RAM disk is not proved so.
#[cfg(windows)]
fn windows_local(dir: &Path) -> Result<(), String> {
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
