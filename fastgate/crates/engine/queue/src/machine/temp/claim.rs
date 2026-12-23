//! A sidecar reserves a name before mkdir, then binds it to the created directory's inode.
//! It stays in the root until the directory is gone, including across retries.
//!
//! A name is the lowest free number, so runs one after the other get the same `TMPDIR` and a tool
//! that keys its cache on it hits again. Creating the sidecar fails when it exists, so that call
//! is the lock on the number, and a number is free only once its sidecar and its folder are gone.

use super::*;
use fastgate_base::fs::flock::FileLock;
use fastgate_base::process::is_uuid;
use rustix::fs::AtFlags;
use std::fs::TryLockError;
const SIDECAR: &str = ".claim-";
/// More claims than this at once means that leftovers are not being swept.
const MOST: u32 = 10_000;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Claim {
    format: u32,
    boot: String,
    name: String,
    pub(super) registration: Registration,
    pub(super) owner: Owner,
    phase: Phase,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Phase {
    Reserved,
    Bound { device: u64, inode: u64 },
}

impl Claim {
    /// Reserves the lowest free number. The caller makes the folder and binds the claim to it.
    pub(super) fn reserve(
        root: &Path,
        registration: Registration,
        owner: Owner,
    ) -> io::Result<(Self, FileLock)> {
        let mut claim = Self {
            format: FORMAT,
            boot: crate::store::boot_id()
                .map_err(|d| io::Error::other(d.cause))?
                .into(),
            name: String::new(),
            registration,
            owner,
            phase: Phase::Reserved,
        };
        for number in 0..MOST {
            claim.name = format!("{PREFIX}{number}");
            // A folder with no sidecar is nobody's to reuse, so its number is taken.
            if free(&root.join(&claim.name))? {
                match claim.publish_first(root) {
                    Ok(lock) => return Ok((claim, lock)),
                    Err(why) if why.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(why) => return Err(why),
                }
            }
        }
        Err(io::Error::other(format!(
            "{MOST} temporary folders are already claimed in {}",
            root.display()
        )))
    }

    pub(super) fn bind(&mut self, root: &Path, directory: &OwnedFd) -> io::Result<FileLock> {
        let stat = fs::fstat(directory)?;
        self.phase = Phase::Bound {
            device: stat.st_dev,
            inode: stat.st_ino,
        };
        self.publish(root)
    }

    /// Publishes the claim, which can be the first file in the queue's folder `root`. Until it is
    /// there, a run that ends may remove the folder.
    fn publish_first(&self, root: &Path) -> io::Result<FileLock> {
        loop {
            match self.publish(root) {
                Err(why) if why.kind() == io::ErrorKind::NotFound => {
                    super::folder::queue_root_at(root)?;
                }
                published => return published,
            }
        }
    }

    fn publish(&self, root: &Path) -> io::Result<FileLock> {
        let mut tmp = tempfile::Builder::new()
            .prefix(".placing-")
            .tempfile_in(root)?;
        let lock = FileLock::exclusive(tmp.as_file().try_clone()?)?;
        serde_json::to_writer(tmp.as_file_mut(), self)?;
        let marker = root.join(sidecar(self.name()));
        match self.phase {
            Phase::Reserved => tmp.persist_noclobber(marker),
            Phase::Bound { .. } => tmp.persist(marker),
        }
        .map_err(|e| e.error)?;
        Ok(lock)
    }

    pub(super) fn name(&self) -> &OsStr {
        OsStr::new(&self.name)
    }

    pub(super) fn owns(&self, directory: &OwnedFd) -> io::Result<()> {
        let stat = fs::fstat(directory)?;
        match self.phase {
            Phase::Bound { device, inode } if (stat.st_dev, stat.st_ino) == (device, inode) => {
                Ok(())
            }
            _ => Err(rustix::io::Errno::STALE.into()),
        }
    }

    pub(super) fn check_current_scope(&self) -> io::Result<()> {
        let boot = crate::store::boot_id().map_err(|d| io::Error::other(d.cause))?;
        let current = machine::cgroup::own().map_err(|d| io::Error::other(d.cause))?;
        let Owner::Slice(owner) = &self.owner else {
            return Err(io::Error::other("the temporary claim has no owning slice"));
        };
        if self.boot != boot
            || owner.extension().is_none_or(|ext| ext != "slice")
            || !owner.starts_with(machine::CGROUP_ROOT)
            || !current.starts_with(owner)
        {
            return Err(io::Error::other(
                "the temporary claim belongs to another scope",
            ));
        }
        Ok(())
    }

    pub(super) fn remove(&self, root: &OwnedFd) -> io::Result<()> {
        let name = self.name();
        match self.phase {
            Phase::Reserved => {
                // Before the bind, mkdir is the only thing permitted to have happened.
                tree::unlink(root, name, AtFlags::REMOVEDIR)?;
            }
            Phase::Bound { .. } => match tree::subdir(root, name) {
                Ok(directory) => {
                    check_private(&directory)?;
                    self.owns(&directory)?;
                    tree::clear(&directory)?;
                    let named = fs::statat(root, name, AtFlags::SYMLINK_NOFOLLOW)?;
                    let held = fs::fstat(&directory)?;
                    if (held.st_dev, held.st_ino) != (named.st_dev, named.st_ino) {
                        return Err(rustix::io::Errno::STALE.into());
                    }
                    tree::unlink(root, name, AtFlags::REMOVEDIR)?;
                }
                Err(rustix::io::Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            },
        }
        tree::unlink(root, sidecar(name), AtFlags::empty())?;
        Ok(())
    }
}

pub(super) fn sidecar(name: &OsStr) -> std::ffi::OsString {
    let mut marker = std::ffi::OsString::from(SIDECAR);
    marker.push(name);
    marker
}

pub(super) fn read(root: &OwnedFd, marker: &OsStr) -> io::Result<Option<(File, Claim)>> {
    let Some(file) = open_small(root, marker)? else {
        return Ok(None);
    };
    let bytes =
        fastgate_base::bounded_io::bytes(&file, 4096, fastgate_base::bounded_io::READ_TIMEOUT)?;
    let Ok(claim) = serde_json::from_slice::<Claim>(&bytes) else {
        return Ok(None);
    };
    let matches = claim.format == FORMAT
        && claim.name.strip_prefix(PREFIX).is_some_and(is_run)
        && sidecar(claim.name()) == marker
        && is_uuid(&claim.boot);
    Ok(matches.then_some((file, claim)))
}

/// Whether nothing is at `path`, not even a link that leads nowhere.
fn free(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(why) => Err(why),
    }
}

/// Whether `id` names a run's folder: a number as [`Claim::reserve`] writes it, or the random ID
/// that earlier versions of fastgate gave, whose leftovers are swept too.
fn is_run(id: &str) -> bool {
    id.parse::<u32>()
        .is_ok_and(|number| number < MOST && number.to_string() == id)
        || is_uuid(id)
}

pub(super) fn sweep_one(root: &OwnedFd, marker: &OsStr, boot: &str) -> io::Result<()> {
    if !marker.as_encoded_bytes().starts_with(SIDECAR.as_bytes()) {
        return Ok(());
    }
    let Some((file, claim)) = read(root, marker)? else {
        return Ok(());
    };
    let lock = match FileLock::try_exclusive(file) {
        Ok(lock) => lock,
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(e)) => return Err(e),
    };
    // A sweeper can open the reserved sidecar while its owner is binding the new inode.
    // Holding a lock on the old sidecar never grants the right to remove its replacement.
    let held = fs::fstat(&lock)?;
    let named = match fs::statat(root, marker, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(named) => named,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if (held.st_dev, held.st_ino) != (named.st_dev, named.st_ino) {
        return Ok(());
    }
    if matches!(claim.phase, Phase::Bound { .. }) && claim.boot == boot && !claim.owner.ended() {
        return Ok(());
    }
    claim.remove(root)
}
