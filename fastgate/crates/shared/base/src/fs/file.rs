//! Identity of an opened file or directory. No file bytes are read.

use crate::time::unix;
#[cfg(unix)]
use std::fs;
use std::fs::{File, Metadata};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Device and inode on Unix, volume serial number and handle file index on Windows.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct FileId {
    pub device: u64,
    pub inode: u64,
}

/// Sets `options` to open the last name itself, never what a link there points at. With
/// `nonblocking`, on Unix the open also never waits on a pipe planted at that name. These flags
/// replace any custom flags set before.
pub fn no_follow(
    options: &mut std::fs::OpenOptions,
    nonblocking: bool,
) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let block = if nonblocking { libc::O_NONBLOCK } else { 0 };
        options.custom_flags(libc::O_NOFOLLOW | block)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _ = nonblocking;
        options.custom_flags(super::windows_rules::FILE_FLAG_OPEN_REPARSE_POINT)
    }
}

/// The text without the UTF-8 byte-order mark that some editors put first. JSON has none, and the
/// tools that read a person's JSON skip it.
pub fn without_mark(text: &[u8]) -> &[u8] {
    text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text)
}

/// Whether `why` says that nothing is at the path, which is also so when a parent in it is a file.
pub fn is_absent(why: &io::Error) -> bool {
    matches!(
        why.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Whether the system denied the look that failed with `why` to this user. What fastgate starts
/// runs as the same user, so what fastgate may not open, a test and a step may not open either.
/// Windows also says so of a file that is being deleted, so there it proves nothing.
pub fn denied(why: &io::Error) -> bool {
    cfg!(unix) && why.kind() == io::ErrorKind::PermissionDenied
}

/// Whether the folder at `path`, whose listing failed with `why`, is shut to this user, who can
/// enter it no more than list it. One that can be entered still opens a file whose name is known.
pub fn shut(path: &Path, why: &io::Error) -> bool {
    denied(why) && std::fs::symlink_metadata(path.join(".")).is_err_and(|why| denied(&why))
}

/// Identity of this exact open handle, even if its name has been replaced.
#[cfg(unix)]
pub fn id_from_file(file: &File) -> io::Result<FileId> {
    Ok(id_from_metadata(&file.metadata()?))
}

/// Identity of this exact open handle, even if its name has been replaced.
#[cfg(windows)]
pub fn id_from_file(file: &File) -> io::Result<FileId> {
    let info = winapi_util::file::information(winapi_util::HandleRef::from_file(file))?;
    let inode = info.file_index();
    if inode == 0 {
        return Err(io::Error::other(
            "the filesystem did not report a file index",
        ));
    }
    Ok(FileId {
        device: info.volume_serial_number(),
        inode,
    })
}

/// Identity already held by a Unix metadata observation.
#[cfg(unix)]
pub fn id_from_metadata(meta: &Metadata) -> FileId {
    use std::os::unix::fs::MetadataExt;
    FileId {
        device: meta.dev(),
        inode: meta.ino(),
    }
}

/// Identity of the entry itself, without following a link at the final component.
#[cfg(unix)]
pub fn id_at(path: &Path) -> io::Result<FileId> {
    Ok(id_from_metadata(&fs::symlink_metadata(path)?))
}

/// Identity of the entry itself, without following a link at the final component.
#[cfg(windows)]
pub fn id_at(path: &Path) -> io::Result<FileId> {
    id_from_file(&open_windows(path, false, false)?)
}

/// Identity held by a Unix `stat` record read from an open descriptor.
#[cfg(unix)]
pub fn id_from_stat(stat: &rustix::fs::Stat) -> FileId {
    #[cfg(target_os = "macos")]
    let device = u64::from(stat.st_dev.cast_unsigned());
    #[cfg(not(target_os = "macos"))]
    let device = stat.st_dev;
    FileId {
        device,
        inode: stat.st_ino,
    }
}

/// Identity of a resolved file or directory, following a link intentionally.
#[cfg(unix)]
pub fn id_following(path: &Path) -> io::Result<FileId> {
    Ok(id_from_metadata(&fs::metadata(path)?))
}

/// Identity of a resolved file or directory, following a link intentionally.
#[cfg(windows)]
pub fn id_following(path: &Path) -> io::Result<FileId> {
    id_from_file(&open_windows(path, false, true)?)
}

/// Whether this entry redirects or supplies an alternate filesystem object.
#[cfg(unix)]
pub fn is_link(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Whether this entry redirects or supplies an alternate filesystem object.
#[cfg(windows)]
pub fn is_link(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & super::windows_rules::FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Open a Windows file or directory for metadata or reading, with explicit reparse handling.
#[cfg(windows)]
pub fn open_windows(path: &Path, read: bool, follow: bool) -> io::Result<File> {
    use super::windows_rules::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = File::options();
    if read {
        options.read(true);
    } else {
        options.access_mode(0);
    }
    let flags = if follow {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    };
    let handle = options.custom_flags(flags).open(path)?;
    if read && !follow {
        filtered_reader(path, handle)
    } else {
        Ok(handle)
    }
}

/// A no-follow handle bypasses normal reparse processing. Cloud and
/// deduplicated data need the filesystem filter to supply their bytes.
/// Hold the original handle until the ordinary reader proves its identity.
#[cfg(windows)]
fn filtered_reader(path: &Path, handle: File) -> io::Result<File> {
    use super::windows_rules::Input;
    let meta = handle.metadata()?;
    if !meta.is_file() || Input::of(&meta) != Input::Filtered {
        return Ok(handle);
    }
    let reader = File::open(path)?;
    if !reader.metadata()?.is_file() || id_from_file(&reader)? != id_from_file(&handle)? {
        return Err(io::Error::other(
            "input changed while opening filtered data",
        ));
    }
    Ok(reader)
}

/// Device/volume identity of an entry described by a no-follow metadata observation.
pub fn id_with_metadata(path: &Path, meta: &Metadata) -> io::Result<FileId> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok(id_from_metadata(meta))
    }
    #[cfg(windows)]
    {
        let _ = meta;
        id_at(path)
    }
}

/// Last write time with subsecond precision.
pub fn modified(meta: &Metadata) -> (i64, i64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.mtime(), meta.mtime_nsec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let ticks = meta.last_write_time();
        (
            (ticks / 10_000_000) as i64,
            ((ticks % 10_000_000) * 100) as i64,
        )
    }
}

/// Inode change time when the stable metadata API supplies it.
pub fn changed(meta: &Metadata) -> Option<(i64, i64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.ctime(), meta.ctime_nsec()))
    }
    #[cfg(windows)]
    {
        let _ = meta;
        None
    }
}

/// The time now on the clock a change time is told by. Linux stamps a change with its coarse
/// clock, which on a loaded machine lags the precise one by more than a tick, so a moment taken
/// from the precise clock can lie after the stamp of a change that came later. A file changed at
/// or after this moment never shows a change time before it. Other systems offer the one clock.
pub fn stamped_now() -> (i64, i64) {
    #[cfg(target_os = "linux")]
    {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::RealtimeCoarse);
        (now.tv_sec, now.tv_nsec)
    }
    #[cfg(not(target_os = "linux"))]
    {
        unix(SystemTime::now()).unwrap_or_default()
    }
}

/// Two writes within one tick of the file system's clock leave the same times. So a file vouches
/// for its bytes only once its times are older than this, as Git treats a file that is as new as
/// its index. Two seconds cover the coarsest clock, which FAT has.
pub const QUIET: Duration = Duration::from_secs(2);

/// The moment [`QUIET`] before `now`. A clock before 1970 makes nothing quiet. On Windows
/// [`modified`] counts from 1601, so by that time nothing is quiet either.
pub fn quiet_before(now: SystemTime) -> (i64, i64) {
    now.checked_sub(QUIET).map_or((i64::MIN, 0), time_of)
}

/// Whole seconds and nanoseconds since 1970. A time before 1970 lies before every file's time.
pub fn time_of(at: SystemTime) -> (i64, i64) {
    unix(at).unwrap_or((i64::MIN, 0))
}

/// Unix permissions and type, or Windows file attributes.
pub fn attributes(meta: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.mode()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
    }
}

/// The user and the group that own the file, or zeros where the platform has neither.
pub fn owner(meta: &Metadata) -> (u32, u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.uid(), meta.gid())
    }
    #[cfg(windows)]
    {
        let _ = meta;
        (0, 0)
    }
}

/// Whether `meta` is a regular file that more than one name leads to. A platform that keeps no
/// change time answers no, because only a moved change time makes the question matter.
pub fn has_other_names(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.is_file() && meta.nlink() > 1
    }
    #[cfg(windows)]
    {
        let _ = meta;
        false
    }
}

/// Number of directory entries (hard links) pointing to this opened file.
pub fn hard_link_count(file: &File) -> io::Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(file.metadata()?.nlink())
    }
    #[cfg(windows)]
    {
        let info = winapi_util::file::information(winapi_util::HandleRef::from_file(file))?;
        Ok(info.number_of_links())
    }
}

/// Whether the current process has write permission on `path` and the file is not marked read-only.
pub fn is_writable(path: &Path, meta: &Metadata) -> bool {
    if meta.permissions().readonly() {
        return false;
    }
    #[cfg(unix)]
    {
        rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
    }
    #[cfg(windows)]
    {
        let _ = path;
        true
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_changed_after_a_reading_of_the_stamp_clock_never_shows_an_earlier_time() {
        let dir = tempfile::tempdir().expect("temp");
        for round in 0..50 {
            let before = stamped_now();
            let path = dir.path().join(format!("f{round}"));
            std::fs::write(&path, "x").expect("file");
            let meta = std::fs::metadata(&path).expect("meta");
            assert!(changed(&meta).expect("change time") >= before);
        }
    }

    #[test]
    fn a_file_is_quiet_two_seconds_after_its_times_and_never_by_a_clock_before_1970() {
        use std::time::UNIX_EPOCH;
        let at = |secs, nanos| UNIX_EPOCH + Duration::new(secs, nanos);
        assert_eq!(quiet_before(at(100, 7)), (98, 7));
        assert_eq!(quiet_before(at(2, 0)), (0, 0));
        assert_eq!(quiet_before(at(1, 0)), (i64::MIN, 0));
        assert_eq!(time_of(UNIX_EPOCH - QUIET), (i64::MIN, 0));
    }

    #[test]
    fn a_link_has_its_own_identity_and_following_it_reaches_the_target() {
        let dir = tempfile::tempdir().expect("temp");
        let target = dir.path().join("target");
        std::fs::write(&target, "x").expect("file");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).expect("link");
        let file_id = id_at(&target).expect("target");
        assert_eq!(id_following(&link).expect("followed"), file_id);
        assert_ne!(id_at(&link).expect("link itself"), file_id);
        assert_eq!(
            id_from_file(&File::open(&target).expect("open")).expect("handle"),
            file_id
        );
        assert!(is_link(&fs::symlink_metadata(&link).expect("meta")));
        assert!(!is_link(&fs::symlink_metadata(&target).expect("meta")));
    }
}
