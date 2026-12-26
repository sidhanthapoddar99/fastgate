//! The memory disk (tmpfs) an account keeps its short-lived files on. One choice for every part
//! of fastgate, so the temporary folders of runs, their private files and the builds in memory
//! all land on the same disk.

use super::tree::{DIRECTORY, WITHIN};
use crate::env::TMPFS_DIR_ENV;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, Mode, OFlags, ResolveFlags, StatFs};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// Where the memory disk is looked for, in this order. Some systems keep `/tmp` on disk, and
/// every Linux has `/dev/shm` in RAM.
pub const MOUNTS: [&str; 2] = ["/tmp", "/dev/shm"];

const TMPFS_MAGIC: fs::FsWord = 0x0102_1994;

/// Whether `fs` describes a tmpfs.
pub fn is_tmpfs_stat(fs: &StatFs) -> bool {
    fs.f_type == TMPFS_MAGIC
}

/// Reuse the check of the temporary filesystem. A zero total on tmpfs means
/// that resource has no limit, even when the free count is zero too.
pub fn scratch_space(path: &Path, disk: &StatFs) -> io::Result<()> {
    let missing = if disk.f_files != 0 && disk.f_ffree == 0 {
        "inodes"
    } else if disk.f_blocks != 0 && disk.f_bavail == 0 {
        "space"
    } else {
        return Ok(());
    };
    Err(io::Error::new(
        io::ErrorKind::StorageFull,
        format!(
            "temporary folder `{}` has no free {missing}",
            path.display()
        ),
    ))
}

/// Whether the open file or folder `fd` lies on tmpfs.
pub fn is_tmpfs(fd: impl AsFd) -> io::Result<bool> {
    Ok(is_tmpfs_stat(&fs::fstatfs(fd)?))
}

/// Whether `path` is there and lies on tmpfs.
pub fn in_ram(path: &Path) -> bool {
    fs::statfs(path).is_ok_and(|fs| is_tmpfs_stat(&fs))
}

/// The first of `mounts` that is tmpfs. With none, the first of all, so a refusal names it.
fn first<'a>(mounts: &[&'a str]) -> &'a Path {
    let ram = mounts.iter().find(|mount| in_ram(Path::new(mount)));
    Path::new(*ram.unwrap_or(&mounts[0]))
}

/// The machine's memory disk, whatever a caller's environment names.
pub fn mount() -> &'static Path {
    first(&MOUNTS)
}

/// The folder that holds the account's folder: the one the user names, or the memory disk.
pub fn base(named: Option<OsString>) -> PathBuf {
    named.map_or_else(|| mount().to_owned(), PathBuf::from)
}

/// The name of this account's folder in [`base`].
pub fn account_name() -> String {
    format!(".fastgate-{}", uid())
}

/// This account's private folder in `base`, open, made when missing if `create` asks for it.
/// `base` must be on tmpfs and keep other accounts from replacing the folder in it.
pub fn account_folder(base: &Path, create: bool) -> io::Result<(PathBuf, OwnedFd)> {
    let invalid = || {
        io::Error::other(format!(
            "{} must be a private or sticky tmpfs directory. Set {TMPFS_DIR_ENV} to one",
            base.display()
        ))
    };
    let real = base
        .canonicalize()
        .map_err(|why| io::Error::new(why.kind(), format!("{}: {why}", base.display())))?;
    if !base.is_absolute() || real != base {
        return Err(invalid());
    }
    let parent = fs::openat2(
        fs::CWD,
        base,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let info = fs::fstat(&parent)?;
    let private = info.st_uid == uid() && info.st_mode & 0o022 == 0;
    let disk = fs::fstatfs(&parent)?;
    if !is_tmpfs_stat(&disk) || !(private || info.st_mode & 0o1000 != 0) {
        return Err(invalid());
    }
    let name = account_name();
    if create {
        scratch_space(base, &disk)?;
        match fs::mkdirat(&parent, name.as_str(), Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let folder = fs::openat2(&parent, name.as_str(), DIRECTORY, Mode::empty(), WITHIN)?;
    check_private(&folder)?;
    Ok((base.join(name), folder))
}

/// An error unless the open folder `fd` belongs to this account and only it can enter.
pub fn check_private(fd: impl AsFd) -> io::Result<()> {
    let meta = fs::fstat(fd)?;
    if meta.st_uid == uid() && meta.st_mode & 0o777 == 0o700 {
        Ok(())
    } else {
        Err(io::Error::other(
            "the temporary directory is not private to this user",
        ))
    }
}

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn folder(mode: u32) -> tempfile::TempDir {
        let folder = tempfile::tempdir_in("/dev/shm").expect("a folder in RAM");
        // Set afterwards, because the umask takes bits away from a folder that is made with them.
        std::fs::set_permissions(folder.path(), PermissionsExt::from_mode(mode)).expect("mode");
        folder
    }

    #[test]
    fn scratch_needs_free_blocks_and_inodes_where_they_are_limited() {
        let path = Path::new("/dev/shm");
        let mut disk = fs::statfs(path).unwrap();
        disk.f_blocks = 100;
        disk.f_bavail = 1;
        disk.f_files = 100;
        disk.f_ffree = 0;
        let error = scratch_space(path, &disk).unwrap_err().to_string();
        assert!(
            error.contains("/dev/shm") && error.contains("inodes"),
            "{error}"
        );
        disk.f_files = 0;
        scratch_space(path, &disk).expect("no inode limit");
        disk.f_bavail = 0;
        let error = scratch_space(path, &disk).unwrap_err().to_string();
        assert!(
            error.contains("/dev/shm") && error.contains("space"),
            "{error}"
        );
        disk.f_blocks = 0;
        scratch_space(path, &disk).expect("no block limit");
    }

    #[test]
    fn a_folder_on_disk_gives_way_to_the_next_one_in_ram() {
        let shm = Path::new("/dev/shm");
        assert_eq!(first(&["/sys", "/dev/shm"]), shm);
        assert_eq!(first(&["/dev/shm", "/sys"]), shm);
        assert_eq!(first(&["/no-such-mount", "/dev/shm"]), shm);
        let none = first(&["/proc", "/sys"]);
        assert_eq!(none, Path::new("/proc"), "the refusal names the first");
        // What the user names stands.
        assert_eq!(base(Some("/proc".into())), Path::new("/proc"));
        assert_eq!(base(None), mount());
    }

    #[test]
    fn the_accounts_folder_is_made_once_and_is_private() {
        let base = folder(0o700);
        let missing = account_folder(base.path(), false).expect_err("nothing is made to read");
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        let (path, _) = account_folder(base.path(), true).expect("made");
        assert_eq!(path, base.path().join(account_name()));
        let mode = path.metadata().expect("folder").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        account_folder(base.path(), true).expect("found");
        account_folder(base.path(), false).expect("read");
    }

    #[test]
    fn a_folder_another_account_could_enter_or_replace_is_refused() {
        // Another account may write here, and no sticky bit keeps it from swapping the folder.
        let open = folder(0o700);
        std::fs::set_permissions(open.path(), PermissionsExt::from_mode(0o777)).expect("mode");
        account_folder(open.path(), true).expect_err("a base open to others");
        assert!(!open.path().join(account_name()).exists());

        let base = folder(0o700);
        let own = base.path().join(account_name());
        std::fs::create_dir(&own).expect("folder");
        std::fs::set_permissions(&own, PermissionsExt::from_mode(0o755)).expect("mode");
        account_folder(base.path(), true).expect_err("a folder open to others");

        let base = folder(0o700);
        symlink(open.path(), base.path().join(account_name())).expect("link");
        account_folder(base.path(), true).expect_err("a link in place of the folder");
    }

    #[test]
    fn a_base_that_is_missing_linked_or_on_disk_is_refused_by_name() {
        let place = folder(0o700);
        let link = place.path().join("link");
        symlink("/dev/shm", &link).expect("link");
        for base in [&place.path().join("missing"), &link, Path::new("/proc")] {
            let refused = account_folder(base, true).expect_err("not a memory disk");
            let named = refused.to_string().contains(&base.display().to_string());
            assert!(named, "{refused}");
        }
    }
}
