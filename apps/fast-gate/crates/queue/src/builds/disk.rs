use super::{Entry, Identity, NAME, Store, tree};
use rustix::fs::{self as rx, AtFlags, OFlags};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const MARK: &str = "owner.json";
pub(super) const PAYLOAD: &str = "target";

pub(super) fn path(store: &Store) -> PathBuf {
    let uid = rustix::process::geteuid().as_raw();
    let tmp = Path::new("/tmp");
    let shared = store
        .root()
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == ".fastgate-queue");
    if shared && rx::statfs(tmp).is_ok_and(|fs| fs.f_type == 0x0102_1994) {
        tmp.join(format!("fastgate-{NAME}-{uid}"))
    } else {
        store.root().join(NAME)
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

pub(super) fn pin(bucket: &Path) -> io::Result<File> {
    let bucket = tree::Bucket::open(bucket)?;
    let lock = marker(&bucket, "pin", OFlags::WRONLY)?;
    rx::flock(&lock, super::FlockOperation::NonBlockingLockExclusive)?;
    Ok(lock)
}

pub(super) fn verify_pin(bucket: &tree::Bucket, pin: &File) -> io::Result<()> {
    let named = marker(bucket, "pin", OFlags::RDONLY)?;
    if tree::identity(&rx::fstat(&named)?) != tree::identity(&rx::fstat(pin)?) {
        return Err(rustix::io::Errno::STALE.into());
    }
    Ok(())
}

fn marker(bucket: &tree::Bucket, name: &str, mode: OFlags) -> io::Result<File> {
    let flags = mode | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(tree::open_at(&bucket.dir, Path::new(name), flags)?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "a RAM build ownership file is not regular",
        ));
    }
    Ok(file)
}

pub(super) fn entry(path: &Path, boot: &str) -> io::Result<Entry> {
    let bucket = tree::Bucket::open(path)?;
    entry_at(&bucket, path, boot)
}

pub(super) fn entry_at(bucket: &tree::Bucket, path: &Path, boot: &str) -> io::Result<Entry> {
    let file = marker(bucket, MARK, OFlags::RDONLY)?;
    let record: Entry = serde_json::from_reader(file.take(64 * 1024))?;
    let key = fast_gate_home::ProjectId::from_git_common_dir(&record.checkout).folder_name();
    if record.boot != boot
        || !record.checkout.is_absolute()
        || path.file_name().is_none_or(|name| name != key.as_str())
    {
        return Err(io::Error::other(
            "RAM build ownership could not be verified",
        ));
    }
    tree::Target::open(bucket, record.payload)?;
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
) -> io::Result<(Entry, u64, File)> {
    DirBuilder::new().mode(0o700).create(bucket)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(bucket.join("pin"))?;
    let pin = pin(bucket)?;
    let payload = bucket.join(PAYLOAD);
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
    Ok((entry, 0, pin))
}

pub(super) fn evict(path: &Path, chosen: &Entry, pin: File) -> io::Result<()> {
    let bucket = tree::Bucket::open(path)?;
    verify_pin(&bucket, &pin)?;
    let read = entry_at(&bucket, path, &chosen.boot)?;
    if read.payload != chosen.payload || read.owner != chosen.owner {
        return Err(io::Error::other("RAM build claim changed before eviction"));
    }
    let target = tree::Target::open(&bucket, read.payload)?;
    // Inspect the whole tree first. Repeat the mount-boundary checks at deletion.
    target.allocated()?;
    target.remove(&bucket)?;
    remove_marker(&bucket, MARK)?;
    match remove_marker(&bucket, "test-binaries.json") {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let expected = tree::identity(&rx::fstat(&pin)?);
    tree::unlink(&bucket.dir, OsStr::new("pin"), expected, AtFlags::empty())?;
    bucket.remove()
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
