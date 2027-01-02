use super::{Entry, Identity, NAME, Store, journal, tree};
use fastgate_base::fs::flock::FileLock;
use fastgate_base::fs::memory::{self, is_tmpfs_stat};
use rustix::fs::{self as rx, AtFlags, OFlags};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

// A bucket moved across catalogue generations still cannot supply an ownership proof.
pub(super) const MARK: &str = "owner-v3.json";
pub(super) const PAYLOAD: &str = "target";

pub(super) fn account() -> PathBuf {
    let uid = rustix::process::geteuid().as_raw();
    memory::mount().join(format!("fastgate-{NAME}-{uid}"))
}

pub(super) fn path(store: &Store) -> PathBuf {
    if store.is_account_queue() {
        // The choice never depends on the free room or on the caller's environment, because two
        // runs that chose differently would each spend the budget.
        account()
    } else {
        store.root().join(NAME)
    }
}

pub(super) fn root(store: &Store) -> io::Result<PathBuf> {
    let root = path(store);
    let parent = root
        .parent()
        .ok_or_else(|| io::Error::other("RAM cache root has no parent"))?;
    if !is_tmpfs_stat(&rx::statfs(parent)?) {
        return Err(io::Error::other(format!(
            "{} is not on tmpfs",
            parent.display()
        )));
    }
    let (_, stats) = private_dir(&root)?;
    check_reserve(&stats)?;
    Ok(root)
}

pub(super) fn private_dir(path: &Path) -> io::Result<(std::os::fd::OwnedFd, rx::StatFs)> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let fd = tree::catalog_dir(path)?;
    let stats = rx::fstatfs(&fd)?;
    #[cfg(test)]
    let stats = tests::with_test_inodes(stats);
    if !is_tmpfs_stat(&stats) {
        return Err(io::Error::other("the RAM cache root is not on tmpfs"));
    }
    Ok((fd, stats))
}

// Only a new build needs the reserve. Cleanup still has to write its deadline.
fn check_reserve(fs: &rx::StatFs) -> io::Result<()> {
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
    Ok(tmpfs_space(path)?.0)
}

pub(super) fn tmpfs_space(path: &Path) -> io::Result<(u64, u64)> {
    if !is_tmpfs_stat(&rx::statfs(path)?) {
        return Err(io::Error::other(
            "the available cache filesystem is not tmpfs",
        ));
    }
    space(path)
}

pub(super) fn free(path: &Path) -> io::Result<u64> {
    Ok(space(path)?.0)
}

fn space(path: &Path) -> io::Result<(u64, u64)> {
    let space = rx::statvfs(path)?;
    let bytes = |blocks: u64| {
        blocks
            .checked_mul(space.f_frsize)
            .ok_or_else(|| io::Error::other("tmpfs capacity overflowed"))
    };
    Ok((bytes(space.f_bavail)?, bytes(space.f_blocks)?))
}

pub(super) struct CachePin(FileLock);

/// Only callers outside admission may wait for a compiler transaction.
pub(super) fn exclusive_catalogue(root: &Path) -> io::Result<FileLock> {
    FileLock::exclusive(tree::catalog_dir(root)?.into())
}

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
            "a RAM cache ownership file is not regular",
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
        .ok_or_else(|| io::Error::other("RAM cache entry has no usable name"))?;
    let record = record_at(bucket, key, boot)?;
    tree::Target::open(bucket, record.payload)?;
    Ok(record)
}

pub(super) fn record_at(bucket: &tree::Bucket, key: &str, boot: &str) -> io::Result<Entry> {
    let file = marker(bucket, MARK, OFlags::RDONLY)?;
    // Every compiler checks all owners under the catalogue lock. Without a
    // buffer the JSON decoder issues one read per byte of each owner's file.
    let record: Entry = serde_json::from_reader(BufReader::new(file.take(4 * 1024 * 1024)))?;
    let expected = Entry::key(&record.checkout, record.recipe.as_ref())?;
    if record.recipe.is_some() && record.packages.is_some() {
        return Err(io::Error::other(
            "a recipe folder cannot own Rust compiler entries",
        ));
    }
    if record.boot != boot || !record.checkout.is_absolute() || expected != key {
        return Err(io::Error::other(
            "RAM cache ownership could not be verified",
        ));
    }
    Ok(record)
}

pub(super) fn save(bucket: &Path, entry: &Entry) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(bucket)?;
    temp.write_all(&serde_json::to_vec(entry)?)?;
    temp.flush()?;
    temp.persist(bucket.join(MARK))?;
    Ok(())
}

pub(super) fn create(
    bucket: &Path,
    checkout: PathBuf,
    checkout_identity: Identity,
    boot: &str,
    recipe: Option<super::recipe::Slot>,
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
        home: None,
        slice: None,
        retained: 0,
        growth: 0,
        used_at: 0,
        measured: None,
        idle: None,
        packages: None,
        recipe,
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
    let mut job = prepare(path, chosen, pin)?;
    #[cfg(test)]
    super::lru_tests::stall(take_eviction_stall());
    job.detach()?;
    job.finish()
}

pub(super) struct Removal {
    path: PathBuf,
    bucket: tree::Bucket,
    pin: CachePin,
    target: tree::Target,
    cargo: Option<tree::CargoLocks>,
}

pub(super) fn prepare(path: &Path, chosen: &Entry, pin: CachePin) -> io::Result<Removal> {
    let bucket = tree::Bucket::open(path)?;
    verify_pin(&bucket, &pin)?;
    let read = entry_at(&bucket, path, &chosen.boot)?;
    if read.payload != chosen.payload || read.owner != chosen.owner {
        return Err(io::Error::other("RAM cache claim changed before eviction"));
    }
    let target = tree::Target::open(&bucket, read.payload)?;
    let cargo = target.lock_cargo(read.recipe.is_none())?;
    // A settled package cache was measured under its checkout pin. The
    // Cargo lock walk still checks the mount boundary before the rename.
    if read.packages.is_none() || read.idle.is_none() {
        target.allocated()?;
    }
    Ok(Removal {
        path: path.to_owned(),
        bucket,
        pin,
        target,
        cargo,
    })
}

impl Removal {
    pub(super) fn detach(&mut self) -> io::Result<()> {
        let name = journal::retirement_name(&self.path)?;
        self.bucket.rename(OsStr::new(&name))?;
        // A profile could have appeared while Cargo could still enter by the original name.
        if let Some(cargo) = &mut self.cargo
            && let Err(error) = self.target.refresh_cargo_locks(cargo)
        {
            self.restore()?;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn restore(&mut self) -> io::Result<()> {
        self.bucket
            .rename(self.path.file_name().expect("opened bucket"))
    }

    /// Keep the retirement record visible during cleanup. Removing its
    /// marker and pin is the only part that needs the catalogue lock.
    pub(super) fn finish_detached(self) -> io::Result<()> {
        self.target.remove(&self.bucket)?;
        let _lock = super::packages::lock(&self.path)?;
        finish_stage(self.bucket, &self.pin)
    }

    pub(super) fn finish(self) -> io::Result<()> {
        self.target.remove(&self.bucket)?;
        finish_stage(self.bucket, &self.pin)
    }
}

/// Deletes the target's files and keeps the bucket with its record. The caller holds the pin.
pub(super) fn empty(path: &Path, entry: &Entry) -> io::Result<()> {
    let bucket = tree::Bucket::open(path)?;
    let target = tree::Target::open(&bucket, entry.payload)?;
    let _cargo = target.lock_cargo(entry.recipe.is_none())?;
    target.empty()
}

#[cfg(test)]
pub(super) type EvictionStall = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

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
        .ok_or_else(|| io::Error::other("the RAM cache entry has no bucket"))?;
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

    thread_local! {
        static LOW_INODES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(super) fn with_test_inodes(mut stats: rx::StatFs) -> rx::StatFs {
        if LOW_INODES.get() {
            stats.f_files = 100_000;
            stats.f_ffree = 19_500;
        }
        stats
    }

    #[test]
    fn a_clear_can_retire_the_deadline_below_the_inode_reserve() {
        use super::super::{clear_idle, fixture_cache, fixture_tmpfs};
        let temp = fixture_tmpfs();
        let home = temp.path();
        let store = Store::at(&home.join("queue")).unwrap();
        let cache =
            fixture_cache(&store, home).with_expiry(home, Some(std::time::Duration::from_secs(60)));
        let bucket = super::super::tests::end_with(&store, cache, 8192);
        LOW_INODES.set(true);
        let reservation = root(&store);
        let result = clear_idle(&store, u64::MAX, |_, _, _| panic!("no packages"));
        LOW_INODES.set(false);
        assert!(reservation.unwrap_err().to_string().contains("inodes"));
        assert!(result.unwrap() >= 8192);
        assert!(!bucket.exists());
        let marker = fs::read(path(&store).with_extension("idle").join("deadline")).unwrap();
        assert_eq!(&marker[..8], &u64::MAX.to_le_bytes());
    }

    #[test]
    fn a_large_owner_record_takes_only_a_few_reads_under_the_catalogue_lock() {
        let calls = || {
            fs::read_to_string("/proc/thread-self/io")
                .ok()?
                .lines()
                .find_map(|line| line.strip_prefix("syscr: "))?
                .parse::<u64>()
                .ok()
        };
        let temp = super::super::fixture_tmpfs();
        let store = Store::at(&temp.path().join("queue")).unwrap();
        let cache = super::super::fixture_cache(&store, temp.path());
        let bucket = cache.directory().parent().unwrap();
        OpenOptions::new()
            .append(true)
            .open(bucket.join(MARK))
            .unwrap()
            .write_all(&[b' '; 32 * 1024])
            .unwrap();
        let Some(before) = calls() else { return };
        let owner = entry(bucket, &cache.boot).unwrap();
        let reads = calls().unwrap() - before;
        assert_eq!(owner.checkout, temp.path());
        assert!(reads < 32, "reading one owner took {reads} calls");
    }

    #[test]
    fn ram_builds_leave_a_fifth_of_the_inodes_free() {
        let mut fs = rx::statfs("/dev/shm").expect("fixture tmpfs");
        fs.f_files = 100;
        fs.f_ffree = 20;
        check_reserve(&fs).expect("exactly a fifth free");
        fs.f_files = 101;
        let error = check_reserve(&fs).expect_err("less than a fifth free");
        assert!(error.to_string().contains("inodes"));
        fs.f_files = 0;
        fs.f_ffree = 0;
        check_reserve(&fs).expect("no inode limit");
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
