use super::{Entry, Identity, NAME, Store, journal, tree};
use rustix::fs::{self as rx, AtFlags, OFlags};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

// A bucket moved across catalogue generations still cannot supply an ownership proof.
pub(super) const MARK: &str = "owner-v2.json";
pub(super) const PAYLOAD: &str = "target";

pub(super) fn path(store: &Store) -> PathBuf {
    let uid = rustix::process::geteuid().as_raw();
    let tmp = Path::new("/tmp");
    let shared = store
        .shared_root()
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == ".fastgate-queue");
    if shared && rx::statfs(tmp).is_ok_and(|fs| fs.f_type == 0x0102_1994) {
        tmp.join(format!("fastgate-{NAME}-{uid}"))
    } else {
        store.shared_root().join(NAME)
    }
}

pub(super) fn root(store: &Store) -> io::Result<PathBuf> {
    let root = path(store);
    let parent = root
        .parent()
        .ok_or_else(|| io::Error::other("RAM build root has no parent"))?;
    if rx::statfs(parent)?.f_type != 0x0102_1994 {
        return Err(io::Error::other(
            "the RAM build root's parent is not on tmpfs",
        ));
    }
    match DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let fd = tree::catalog_dir(&root)?;
    if rx::fstatfs(&fd)?.f_type != 0x0102_1994 {
        return Err(io::Error::other("the RAM build root is not on tmpfs"));
    }
    Ok(root)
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
    if rx::statfs(path)?.f_type != 0x0102_1994 {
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

pub(super) struct CachePin(File);

impl Drop for CachePin {
    fn drop(&mut self) {
        // A concurrent fork can keep the open file description alive until exec.
        let _ = rx::flock(&self.0, super::FlockOperation::Unlock);
    }
}

pub(super) fn lock_catalogue(root: &Path) -> io::Result<CachePin> {
    super::check_deadline()?;
    let dir = tree::catalog_dir(root)?;
    rx::flock(&dir, super::FlockOperation::NonBlockingLockExclusive)?;
    Ok(CachePin(File::from(dir)))
}

pub(super) fn pin(bucket: &Path) -> io::Result<CachePin> {
    let bucket = tree::Bucket::open(bucket)?;
    let lock = marker(&bucket, "pin", OFlags::WRONLY)?;
    rx::flock(&lock, super::FlockOperation::NonBlockingLockExclusive)?;
    Ok(CachePin(lock))
}

pub(super) fn verify_pin(bucket: &tree::Bucket, pin: &CachePin) -> io::Result<()> {
    let named = marker(bucket, "pin", OFlags::RDONLY)?;
    if tree::identity(&rx::fstat(&named)?) != tree::identity(&rx::fstat(&pin.0)?) {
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
    let expected = fast_gate_home::ProjectId::from_git_common_dir(&record.checkout).folder_name();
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
    match remove_marker(&bucket, "test-binaries.json") {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    remove_marker(&bucket, MARK)?;
    let expected = tree::identity(&rx::fstat(&pin.0)?);
    tree::unlink(&bucket.dir, OsStr::new("pin"), expected, AtFlags::empty())?;
    bucket.remove()
}

pub(super) fn occupied(path: &Path) -> io::Result<u64> {
    match tree::Bucket::open(path) {
        Ok(bucket) => bucket.allocated(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

pub(super) fn quarantined(path: &Path) -> io::Result<u64> {
    // An interrupted stage with a surviving pin has no verifiable bound for future writes.
    let _pin = match pin(path) {
        Ok(pin) => Some(pin),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    occupied(path)
}

fn remove_marker(bucket: &tree::Bucket, name: &str) -> io::Result<()> {
    let held = marker(bucket, name, OFlags::RDONLY)?;
    let expected = tree::identity(&rx::fstat(&held)?);
    tree::unlink(&bucket.dir, OsStr::new(name), expected, AtFlags::empty())
}

pub(super) fn allocated(dir: &Path, expected: Identity) -> io::Result<u64> {
    let path = dir
        .parent()
        .filter(|_| dir.file_name() == Some(OsStr::new(PAYLOAD)))
        .ok_or_else(|| io::Error::other("the RAM target has no bucket"))?;
    let bucket = tree::Bucket::open(path)?;
    tree::Target::open(&bucket, expected)?.allocated()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_releases_its_pin_even_if_a_child_still_holds_the_file() {
        let temp = super::super::fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).expect("queue");
        let cache = super::super::fixture_cache(&store, temp.path());
        let bucket = cache.directory().parent().expect("bucket").to_owned();
        // A duplicate refers to the same open file description as a pre-exec child.
        let inherited = cache._pin.0.try_clone().expect("duplicate pin file");
        let busy = pin(&bucket).err().expect("cache still owns the pin");
        assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
        drop(cache);
        let _next = pin(&bucket).expect("pin released before the duplicate closes");
        drop(inherited);
    }
}
