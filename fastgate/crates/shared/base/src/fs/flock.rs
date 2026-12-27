//! Release an advisory file lock when its owner is done, even while another descriptor is open.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long an owner waits for looks at its lock file to end. A look takes microseconds.
const LOOKS_END: Duration = Duration::from_secs(2);

/// Opens the lock file at `path` for locking, made if missing and never truncated, without
/// following a link at its last name. Nobody reads its bytes, so a whole-file lock on it never
/// stops a reader.
pub fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
        options.open(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let file = options
            .custom_flags(super::windows_rules::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if !super::windows_rules::plain_file(file.metadata()?.file_attributes()) {
            return Err(io::Error::other("a lock must be a plain file"));
        }
        Ok(file)
    }
}

/// Opens the lock file at `path` for reading and writing, made if missing and never truncated,
/// without following a link at its last name and, on Unix, without blocking, so a pipe planted at
/// that name fails at once instead of stalling the caller.
pub fn open_lock_file_nonblocking(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
    }
    #[cfg(windows)]
    {
        open_lock_file(path)
    }
}

/// Opens the private lock file at `path`, made if missing and never truncated, as [`open_private`]
/// does.
pub fn open_private_lock(path: &Path, refusal: &str) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    open_private(&mut options, path, refusal)
}

/// Opens `path` as `options` say, for a file that belongs to this account alone: one made here has
/// the mode 0600. A link at its last name is not followed, a pipe planted there does not stall the
/// caller, and anything but a plain file is an error that says `refusal`.
pub fn open_private(options: &mut OpenOptions, path: &Path, refusal: &str) -> io::Result<File> {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    let file = super::file::no_follow(options, true).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || super::file::is_link(&meta) {
        return Err(io::Error::other(refusal));
    }
    Ok(file)
}

/// The file whose lock is the lock of the folder `dir` itself. On Unix it is the folder's own held
/// descriptor. Windows refuses a lock on a folder's handle, so there it is the file named
/// [`FOLDER_LOCK_NAME`](super::windows_rules::FOLDER_LOCK_NAME) inside the folder, which no one can
/// remove or replace while any holder has it open.
pub fn folder_lock_file(dir: super::dir::Dir) -> io::Result<File> {
    #[cfg(unix)]
    {
        Ok(dir.into_file())
    }
    #[cfg(windows)]
    {
        use super::windows_rules as rules;
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(rules::PINNED_DIR_SHARE)
            .custom_flags(rules::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir.path().join(rules::FOLDER_LOCK_NAME))?;
        if !rules::plain_file(file.metadata()?.file_attributes()) {
            return Err(io::Error::other("a lock must be a plain file"));
        }
        Ok(file)
    }
}

/// Whether an owner holds the lock file at `path`, or `None` when it cannot be told. The look shares
/// the lock for a moment, so two looks never take each other for an owner, and an owner that may meet
/// one takes its lock with [`FileLock::past_looks`].
pub fn held(path: &Path) -> Option<bool> {
    let file = open_lock_file(path).ok()?;
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            Some(false)
        }
        Err(TryLockError::WouldBlock) => Some(true),
        Err(TryLockError::Error(_)) => None,
    }
}

#[derive(Debug)]
pub struct FileLock(Option<File>);

impl FileLock {
    pub fn exclusive(file: File) -> io::Result<Self> {
        file.lock()?;
        Ok(Self::from_locked(file))
    }

    /// Wait for the file or an interrupt, whichever comes first. The waiter owns only
    /// the descriptor. If the caller has left, a late grant drops without doing any work.
    pub fn exclusive_or_stop(file: File) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::io::Read;
            use std::os::unix::net::UnixStream;
            let (ready, done) = crate::launch::locked(UnixStream::pair)?;
            let waiter = std::thread::Builder::new().spawn(move || {
                let lock = Self::exclusive(file);
                drop(done);
                lock
            })?;
            let _ = crate::stop::Until(ready).read(&mut [0])?;
            if crate::stop::asked() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            waiter.join().map_err(|_| io::ErrorKind::Other)?
        }
        #[cfg(not(unix))]
        Self::exclusive(file)
    }

    /// Both admission and contended work directories can lose their grant
    /// while a peer holds the lock. Keep the wait on the calling thread.
    pub fn exclusive_until<E>(
        file: File,
        end: Instant,
        check: impl Fn() -> Result<(), E>,
        error: impl Fn(io::Error) -> E,
    ) -> Result<Self, E> {
        let mut wait = Duration::from_micros(250);
        while Instant::now() < end {
            check()?;
            match file.try_lock() {
                Ok(()) => return Ok(FileLock::from_locked(file)),
                Err(TryLockError::WouldBlock) => {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()).min(wait));
                    wait = (wait * 2).min(Duration::from_millis(5));
                }
                Err(TryLockError::Error(e)) => return Err(error(e)),
            }
        }
        let e = std::io::Error::new(std::io::ErrorKind::TimedOut, "lock deadline elapsed");
        Err(error(e))
    }

    pub fn try_exclusive(file: File) -> Result<Self, TryLockError> {
        file.try_lock()?;
        Ok(Self::from_locked(file))
    }

    /// Takes a lock that others look at with [`held`]: waits a moment for a look to end, so it fails
    /// only on another owner.
    pub fn past_looks(file: File) -> Result<Self, TryLockError> {
        let until = Instant::now() + LOOKS_END;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self::from_locked(file)),
                Err(TryLockError::WouldBlock) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(why) => return Err(why),
            }
        }
    }

    /// Take responsibility for releasing a flock already held by this file description.
    pub fn from_locked(file: File) -> Self {
        Self(Some(file))
    }

    pub fn file(&self) -> &File {
        self.0.as_ref().expect("the guard holds the locked file")
    }

    /// Runs `start`, which starts a child process, with this lock's descriptor kept open across
    /// the child's exec. The child then holds the lock until it ends, also when this process dies
    /// first, so a writer that must finish under the lock never runs unlocked. Only the children
    /// that `start` starts get it. On Windows a byte lock cannot pass to a child, so this refuses
    /// and starts nothing, rather than leave a writer that could outlive its lock.
    pub fn shared_with_child<R>(&self, start: impl FnOnce() -> R) -> io::Result<R> {
        #[cfg(unix)]
        {
            use rustix::io::{FdFlags, fcntl_setfd};
            fcntl_setfd(self, FdFlags::empty())?;
            let started = start();
            fcntl_setfd(self, FdFlags::CLOEXEC)?;
            Ok(started)
        }
        #[cfg(windows)]
        {
            let _ = start;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "on Windows a lock cannot pass to the process that must finish under it",
            ))
        }
    }

    pub fn unlock(mut self) -> io::Result<File> {
        let file = self.0.take().expect("the guard holds the locked file");
        file.unlock()?;
        Ok(file)
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for FileLock {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.file().as_fd()
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            // Fork can keep a copy of the open file description until exec.
            let _ = file.unlock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::dir::Dir;

    #[test]
    fn a_look_sees_an_owner_and_never_another_look() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("mark");
        let look = open_lock_file(&path).expect("the file");
        look.try_lock_shared().expect("a look");
        assert_eq!(held(&path), Some(false), "two looks at once");
        drop(look);
        let owner = FileLock::past_looks(open_lock_file(&path).expect("the file")).expect("free");
        assert_eq!(held(&path), Some(true));
        drop(owner);
        assert_eq!(held(&path), Some(false));
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_a_plain_one_that_only_this_account_reads() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("a folder");
        let at = |name: &str| dir.path().join(name);
        let lock = open_private_lock(&at("lock"), "not plain").expect("a new file");
        assert_eq!(lock.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(at("kept"), "12").unwrap();
        open_private_lock(&at("kept"), "not plain").expect("a file that is there");
        assert_eq!(std::fs::read(at("kept")).unwrap(), b"12");

        std::os::unix::fs::symlink(at("kept"), at("link")).unwrap();
        std::os::unix::fs::symlink(at("missing"), at("dangling")).unwrap();
        std::fs::create_dir(at("folder")).unwrap();
        nix::unistd::mkfifo(&at("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        for name in ["link", "dangling", "folder", "pipe"] {
            open_private_lock(&at(name), "not plain").expect_err(name);
        }
        assert!(!at("missing").exists(), "no link was followed");
        // Opened to be read alone, a pipe and a folder open at once, and the look refuses them.
        for name in ["folder", "pipe"] {
            let refused = open_private(File::options().read(true), &at(name), "not plain");
            assert_eq!(refused.expect_err(name).to_string(), "not plain");
        }
    }

    /// A child started inside `shared_with_child` has the lock's descriptor, so it holds the lock;
    /// a child started after it has none.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_started_while_shared_holds_the_lock_and_a_later_one_does_not() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("lease");
        let lock = FileLock::exclusive(open_lock_file(&path).expect("the file")).expect("free");
        let fds = || {
            let out = std::process::Command::new("sh")
                .args(["-c", "ls -l /proc/$$/fd"])
                .output()
                .expect("sh runs");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let shared = lock.shared_with_child(fds).expect("shared");
        assert!(shared.contains(path.to_str().unwrap()), "{shared}");
        let later = fds();
        assert!(!later.contains(path.to_str().unwrap()), "{later}");
    }

    /// A folder's lock is exclusive between two holders, and on Windows, where it is a file in the
    /// folder, that file cannot be removed while it is held.
    #[test]
    fn a_folder_lock_is_exclusive_and_its_file_stays_while_held() {
        let dir = tempfile::tempdir().expect("a folder");
        let open = || folder_lock_file(Dir::open(dir.path()).expect("pinned")).expect("lock file");
        let held = FileLock::try_exclusive(open()).expect("the first holder locks it");
        assert!(matches!(
            FileLock::try_exclusive(open()),
            Err(TryLockError::WouldBlock)
        ));
        #[cfg(windows)]
        assert!(
            std::fs::remove_file(
                dir.path()
                    .join(super::super::windows_rules::FOLDER_LOCK_NAME)
            )
            .is_err(),
            "the held lock file cannot be removed"
        );
        held.unlock().expect("released");
        FileLock::try_exclusive(open()).expect("free again");
    }
}
