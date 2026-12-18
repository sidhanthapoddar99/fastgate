use super::{Entry, Identity, NAME, Store, journal, tree};
use fastgate_base::fs::flock::FileLock;
use rustix::fs::{self as rx, AtFlags, OFlags};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

// A bucket moved across catalogue generations still cannot supply an ownership proof.
pub(super) const MARK: &str = "owner-v2.json";
pub(super) const PAYLOAD: &str = "target";

/// Where the account's cache may live. The choice never depends on the free room or on the
/// caller's environment, because two runs that chose differently would each spend the budget.
const MOUNTS: [&str; 2] = ["/tmp", "/dev/shm"];

fn is_tmpfs(fs: &rx::StatFs) -> bool {
    fs.f_type == 0x0102_1994
}

/// The first mount that is tmpfs, or the first of all when none is.
fn mount<'a>(mounts: &[&'a Path]) -> &'a Path {
    let ram = |path: &&&Path| rx::statfs(**path).is_ok_and(|fs| is_tmpfs(&fs));
    mounts.iter().find(ram).unwrap_or(&mounts[0])
}

pub(super) fn shared_mount() -> &'static Path {
    mount(&MOUNTS.map(Path::new))
}

pub(super) fn path(store: &Store) -> PathBuf {
    let uid = rustix::process::geteuid().as_raw();
    if store.is_account_queue() {
        shared_mount().join(format!("fastgate-{NAME}-{uid}"))
    } else {
        store.root().join(NAME)
    }
}

pub(super) fn root(store: &Store) -> io::Result<PathBuf> {
    let root = path(store);
    let parent = root
        .parent()
        .ok_or_else(|| io::Error::other("RAM build root has no parent"))?;
    if !is_tmpfs(&rx::statfs(parent)?) {
        return Err(io::Error::other(format!(
            "{} is not on tmpfs",
            parent.display()
        )));
    }
    match DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let fd = tree::catalog_dir(&root)?;
    check_root(&rx::fstatfs(&fd)?)?;
    Ok(root)
}

fn check_root(fs: &rx::StatFs) -> io::Result<()> {
    if !is_tmpfs(fs) {
        return Err(io::Error::other("the RAM build root is not on tmpfs"));
    }
    // tmpfs can run out of file slots while it still has bytes free. An unlimited mount
    // reports zero total inodes, so it needs no reserve.
    if fs.f_ffree < fs.f_files.div_ceil(5) {
        return Err(io::Error::other(
            "tmpfs has fewer than 20% of its inodes free",
        ));
    }
    Ok(())
}

fn private(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = path.symlink_metadata()?;
    if metadata.is_dir()
        && metadata.uid() == rustix::process::geteuid().as_raw()
        && metadata.mode() & 0o777 == 0o700
    {
        Ok(metadata)
    } else {
        Err(io::Error::other(format!(
            "{} is not a private directory",
            path.display()
        )))
    }
}

pub(super) fn exists(path: &Path) -> io::Result<bool> {
    match tree::catalog_dir(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn free_tmpfs(path: &Path) -> io::Result<u64> {
    if !is_tmpfs(&rx::statfs(path)?) {
        return Err(io::Error::other(
            "the available cache filesystem is not tmpfs",
        ));
    }
    free(path)
}

pub(super) fn free(path: &Path) -> io::Result<u64> {
    let space = rx::statvfs(path)?;
    space
        .f_bavail
        .checked_mul(space.f_frsize)
        .ok_or_else(|| io::Error::other("tmpfs capacity overflowed"))
}

pub(super) struct CachePin(FileLock);

pub(super) fn lock_catalogue(root: &Path) -> io::Result<CachePin> {
    super::check_deadline()?;
    let dir = tree::catalog_dir(root)?;
    Ok(CachePin(FileLock::try_exclusive(dir.into())?))
}

/// [`lock_catalogue`], after the run that holds it now, until the caller's deadline.
pub(super) fn wait_catalogue(root: &Path) -> io::Result<CachePin> {
    loop {
        match lock_catalogue(root) {
            Err(busy) if busy.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            settled => return settled,
        }
    }
}

pub(super) fn pin(bucket: &Path) -> io::Result<CachePin> {
    let bucket = tree::Bucket::open(bucket)?;
    let lock = marker(&bucket, "pin", OFlags::WRONLY)?;
    Ok(CachePin(FileLock::try_exclusive(lock)?))
}

pub(super) fn verify_pin(bucket: &tree::Bucket, pin: &CachePin) -> io::Result<()> {
    let named = marker(bucket, "pin", OFlags::RDONLY)?;
    if tree::identity(&rx::fstat(&named)?) != tree::identity(&rx::fstat(pin.0.file())?) {
        return Err(rustix::io::Errno::STALE.into());
    }
    Ok(())
}

fn marker(bucket: &tree::Bucket, name: &str, mode: OFlags) -> io::Result<File> {
    let flags = mode | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let path = Path::new(name);
    let file = tree::open_at(&bucket.dir, path, flags)?;
    let stat = rx::fstat(&file)?;
    tree::ensure_owner(&stat, path)?;
    if tree::kind(&stat) != rx::FileType::RegularFile {
        return Err(io::Error::other(
            "a RAM build ownership file is not regular",
        ));
    }
    Ok(File::from(file))
}

pub(super) fn entry(path: &Path, boot: &str) -> io::Result<Entry> {
    let bucket = tree::Bucket::open(path)?;
    entry_at(&bucket, path, boot)
}

pub(super) fn entry_at(bucket: &tree::Bucket, path: &Path, boot: &str) -> io::Result<Entry> {
    let key = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| io::Error::other("RAM build bucket has no usable name"))?;
    let record = record_at(bucket, key, boot)?;
    tree::Target::open(bucket, record.payload)?;
    Ok(record)
}

pub(super) fn record_at(bucket: &tree::Bucket, key: &str, boot: &str) -> io::Result<Entry> {
    let file = marker(bucket, MARK, OFlags::RDONLY)?;
    let record: Entry = serde_json::from_reader(file.take(64 * 1024))?;
    let expected = fastgate_store::ProjectId::from_git_common_dir(&record.checkout).folder_name();
    if record.boot != boot || !record.checkout.is_absolute() || expected != key {
        return Err(io::Error::other(
            "RAM build ownership could not be verified",
        ));
    }
    Ok(record)
}

pub(super) fn save(bucket: &Path, entry: &Entry) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(bucket)?;
    serde_json::to_writer(&mut temp, entry)?;
    temp.flush()?;
    temp.persist(bucket.join(MARK))?;
    Ok(())
}

pub(super) fn create(
    bucket: &Path,
    checkout: PathBuf,
    checkout_identity: Identity,
    boot: &str,
) -> io::Result<(Entry, u64, CachePin)> {
    let stage = journal::create_stage(bucket)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(stage.join("pin"))?;
    let pin = pin(&stage)?;
    let payload = stage.join(PAYLOAD);
    DirBuilder::new().mode(0o700).create(&payload)?;
    let entry = Entry {
        boot: boot.to_owned(),
        checkout,
        checkout_identity,
        payload: Identity::of(&private(&payload)?),
        owner: None,
        slice: None,
        retained: 0,
        growth: 0,
        used_at: 0,
        measured: None,
        idle: None,
    };
    save(&stage, &entry)?;
    let mut pinned = tree::Bucket::open(&stage)?;
    verify_pin(&pinned, &pin)?;
    pinned.rename(
        bucket
            .file_name()
            .ok_or_else(|| io::Error::other("RAM bucket has no name"))?,
    )?;
    Ok((entry, 0, pin))
}

pub(super) fn evict(path: &Path, chosen: &Entry, pin: CachePin) -> io::Result<()> {
    let mut bucket = tree::Bucket::open(path)?;
    verify_pin(&bucket, &pin)?;
    let read = entry_at(&bucket, path, &chosen.boot)?;
    if read.payload != chosen.payload || read.owner != chosen.owner {
        return Err(io::Error::other("RAM build claim changed before eviction"));
    }
    let target = tree::Target::open(&bucket, read.payload)?;
    let mut cargo = target.lock_cargo()?;
    // Inspect the whole tree first. Keep its ownership record through any interrupted removal.
    target.allocated()?;
    #[cfg(test)]
    if let Some((entered, resume)) = take_eviction_stall() {
        let _ = entered.send(());
        let _ = resume.recv();
    }
    bucket.rename(OsStr::new(&journal::retirement_name(path)?))?;
    // A new profile might have appeared after the first lock walk. Check again after
    // detaching the bucket, when Cargo can no longer enter it by the published path.
    if let Err(error) = target.refresh_cargo_locks(&mut cargo) {
        let original = path.file_name().expect("an opened bucket has a name");
        bucket.rename(original)?;
        return Err(error);
    }
    target.remove(&bucket)?;
    finish_stage(bucket, &pin)
}

/// Deletes the target's files and keeps the bucket with its record. The caller holds the pin.
pub(super) fn empty(path: &Path, entry: &Entry) -> io::Result<()> {
    let bucket = tree::Bucket::open(path)?;
    let target = tree::Target::open(&bucket, entry.payload)?;
    let _cargo = target.lock_cargo()?;
    target.empty()
}

#[cfg(test)]
type EvictionStall = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

#[cfg(test)]
thread_local! {
    static EVICTION_STALL: std::cell::RefCell<Option<EvictionStall>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn install_eviction_stall(stall: Option<EvictionStall>) -> impl Drop {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            EVICTION_STALL.take();
        }
    }
    EVICTION_STALL.replace(stall);
    Clear
}

#[cfg(test)]
pub(super) fn take_eviction_stall() -> Option<EvictionStall> {
    EVICTION_STALL.take()
}

pub(super) fn finish_stage(bucket: tree::Bucket, pin: &CachePin) -> io::Result<()> {
    remove_marker(&bucket, MARK)?;
    let expected = tree::identity(&rx::fstat(&pin.0)?);
    tree::unlink(&bucket.dir, OsStr::new("pin"), expected, AtFlags::empty())?;
    bucket.remove()
}

pub(super) fn quarantined(path: &Path) -> io::Result<u64> {
    // An interrupted stage with a surviving pin has no verifiable bound for future writes.
    let _pin = match pin(path) {
        Ok(pin) => Some(pin),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    match tree::Bucket::open(path) {
        Ok(bucket) => bucket.allocated(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

fn remove_marker(bucket: &tree::Bucket, name: &str) -> io::Result<()> {
    let held = marker(bucket, name, OFlags::RDONLY)?;
    let expected = tree::identity(&rx::fstat(&held)?);
    tree::unlink(&bucket.dir, OsStr::new(name), expected, AtFlags::empty())
}

pub(super) fn allocated(dir: &Path, expected: Identity) -> io::Result<u64> {
    #[cfg(test)]
    WALKS.with_borrow_mut(|walks| walks.push(dir.to_owned()));
    let path = dir
        .parent()
        .filter(|_| dir.file_name() == Some(OsStr::new(PAYLOAD)))
        .ok_or_else(|| io::Error::other("the RAM target has no bucket"))?;
    let bucket = tree::Bucket::open(path)?;
    tree::Target::open(&bucket, expected)?.allocated()
}

#[cfg(test)]
thread_local! {
    static WALKS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The targets [`allocated`] walked on this thread since the last call, oldest first.
#[cfg(test)]
pub(super) fn take_walks() -> Vec<PathBuf> {
    WALKS.take()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_builds_leave_a_fifth_of_the_inodes_free() {
        let mut fs = rx::statfs("/dev/shm").expect("fixture tmpfs");
        fs.f_files = 100;
        fs.f_ffree = 20;
        check_root(&fs).expect("exactly a fifth free");
        fs.f_files = 101;
        let error = check_root(&fs).expect_err("less than a fifth free");
        assert!(error.to_string().contains("inodes"));
        fs.f_files = 0;
        fs.f_ffree = 0;
        check_root(&fs).expect("no inode limit");
    }

    #[test]
    fn the_accounts_folder_goes_to_the_first_mount_that_is_tmpfs() {
        let [disk, shm, proc] = ["/sys", "/dev/shm", "/proc"].map(Path::new);
        assert_eq!(mount(&[disk, shm]), shm);
        assert_eq!(mount(&[shm, disk]), shm);
        assert_eq!(mount(&[disk, proc]), disk, "the refusal names the first");
    }

    #[test]
    fn a_cache_releases_its_pin_even_if_a_child_still_holds_the_file() {
        let temp = super::super::fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("queue");
        let cache = super::super::fixture_cache(&store, temp.path());
        let bucket = cache.directory().parent().expect("bucket").to_owned();
        // A duplicate refers to the same open file description as a pre-exec child.
        let inherited = cache._pin.0.file().try_clone().expect("duplicate pin file");
        let busy = pin(&bucket).err().expect("cache still owns the pin");
        assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
        drop(cache);
        let _next = pin(&bucket).expect("pin released before the duplicate closes");
        drop(inherited);
    }
}
