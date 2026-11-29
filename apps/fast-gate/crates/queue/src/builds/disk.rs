use super::{Entry, Identity, NAME, Store};
use rustix::fs::{self as rx, Mode, OFlags};
use std::collections::BTreeSet;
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
    private(&root)?;
    let fd = rx::open(&root, OFlags::DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?;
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
    match private(path) {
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
    private(bucket)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(false)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(bucket.join("pin"))?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::other("RAM build pin is not a regular file"));
    }
    rx::flock(&lock, super::FlockOperation::NonBlockingLockExclusive)?;
    Ok(lock)
}

pub(super) fn entry(bucket: &Path, boot: &str) -> io::Result<Entry> {
    private(bucket)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(bucket.join(MARK))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("RAM build claim is not a regular file"));
    }
    let record: Entry = serde_json::from_reader(file.take(64 * 1024))?;
    let key = fast_gate_home::ProjectId::from_git_common_dir(&record.checkout).folder_name();
    if record.boot != boot
        || !record.checkout.is_absolute()
        || bucket.file_name().is_none_or(|name| name != key.as_str())
        || Identity::of(&private(&bucket.join(PAYLOAD))?) != record.payload
    {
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

pub(super) fn evict(bucket: &Path, chosen: &Entry, _pin: File) -> io::Result<()> {
    let read = entry(bucket, &chosen.boot)?;
    if read.payload != chosen.payload || read.owner != chosen.owner {
        return Err(io::Error::other("RAM build claim changed before eviction"));
    }
    fs::remove_dir_all(bucket.join(PAYLOAD))?;
    fs::remove_file(bucket.join(MARK))?;
    fs::remove_file(bucket.join("pin"))?;
    match fs::remove_file(bucket.join("test-binaries.json")) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::remove_dir(bucket)
}

pub(super) fn allocated(dir: &Path, expected: Identity) -> io::Result<u64> {
    if Identity::of(&private(dir)?) != expected {
        return Err(io::Error::other(
            "RAM build directory changed before measurement",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut bytes = 0_u64;
    while let Some(path) = stack.pop() {
        let meta = path.symlink_metadata()?;
        if meta.dev() != expected.dev {
            return Err(io::Error::other(
                "RAM build directory contains another filesystem",
            ));
        }
        if !seen.insert(meta.ino()) {
            continue;
        }
        bytes = super::sum(bytes, meta.blocks().saturating_mul(512))?;
        if meta.is_dir() {
            for child in path.read_dir()? {
                stack.push(child?.path());
            }
        }
    }
    Ok(bytes)
}
