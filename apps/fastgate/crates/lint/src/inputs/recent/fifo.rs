//! Verify the type of a recorded open against the native publication window.

use super::memory::Devices;
use super::{Window, changed, invalid, unchanged};
use fastgate_observe::{CargoHomeIdentity, CargoHomeWitness};
use rustix::fs::{CWD, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Component, Path, PathBuf},
};

/// A type observation shares the pre-launch cutoff with the final publication scan.
pub struct FifoProbe {
    not_before: (i64, i64),
    directories: HashSet<PathBuf>,
    objects: HashMap<PathBuf, bool>,
    /// Pinned at the first open that received a character device.
    devices: Option<Devices>,
}

impl FifoProbe {
    pub(in crate::inputs) fn new(window: &Window) -> Self {
        Self {
            not_before: window.not_before,
            directories: HashSet::new(),
            objects: HashMap::new(),
            devices: None,
        }
    }

    /// Checks a kernel-reported name without opening it for data. The whole-checkout scan
    /// checks the namespace inside `root`; other namespaces need their own ancestor checks.
    pub fn is_fifo(&mut self, root: &Path, path: &Path) -> io::Result<bool> {
        self.is_fifo_opened(root, path, None, None)
    }

    /// Checks the kernel's name for an open's descriptor. Only the exact witnessed Cargo home
    /// can use directory identity in place of its times. `device` is the character device
    /// number the open received: a memory device in a devtmpfs `/dev` that the same name still
    /// holds is answered by that identity, whatever else changed in the directory.
    pub fn is_fifo_opened(
        &mut self,
        root: &Path,
        path: &Path,
        cargo_home: Option<&CargoHomeWitness>,
        device: Option<(u32, u32)>,
    ) -> io::Result<bool> {
        if let Some(number) = device
            && self
                .devices
                .get_or_insert_with(Devices::pin)
                .identify(path, number)
        {
            return Ok(false);
        }
        let home = cargo_home
            .filter(|home| path.starts_with(home.path()) && path != home.path())
            .map(|home| (home.path(), home.identity()));
        // An ancestor proof that skips Cargo home's timestamps cannot serve an ordinary open.
        if home.is_none()
            && let Some(found) = self.objects.get(path)
        {
            return Ok(*found);
        }
        let meta = stat(path)?;
        let kind = FileType::from_raw_mode(meta.st_mode);
        if kind == FileType::Fifo {
            return Ok(true);
        }
        unchanged(&meta, self.not_before)?;
        let scanned = path
            .strip_prefix(root)
            .is_ok_and(|relative| relative.components().all(|part| part.as_os_str() != ".git"));
        if !scanned {
            self.check_parents(path, home)?;
        }
        if home.is_none() {
            self.objects.insert(path.to_owned(), false);
        }
        Ok(false)
    }

    fn check_parents(
        &mut self,
        path: &Path,
        home: Option<(&Path, CargoHomeIdentity)>,
    ) -> io::Result<()> {
        for parent in path.ancestors().skip(1) {
            if home.is_none() && self.directories.contains(parent) {
                break;
            }
            stat(parent)
                .and_then(|found| match home {
                    Some((directory, identity)) if parent == directory => {
                        if CargoHomeIdentity::from(found) == identity {
                            Ok(())
                        } else {
                            Err(changed("the recorded Cargo home directory changed"))
                        }
                    }
                    _ => unchanged(&found, self.not_before),
                })
                .map_err(|error| {
                    io::Error::new(error.kind(), format!("{}: {error}", parent.display()))
                })?;
        }
        if home.is_none() {
            self.directories
                .extend(path.ancestors().skip(1).map(Path::to_owned));
        }
        Ok(())
    }
}

fn stat(path: &Path) -> io::Result<Stat> {
    if !path.is_absolute()
        || path.components().any(|part| part == Component::ParentDir)
        || fastgate_observe::forbidden(path)
    {
        return Err(invalid());
    }
    let fd = openat2(
        CWD,
        path,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    let meta = fstat(&fd)?;
    if FileType::from_raw_mode(meta.st_mode) == FileType::Symlink {
        return Err(invalid());
    }
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, File},
        os::unix::fs::PermissionsExt,
        time::{Duration, SystemTime},
    };

    #[test]
    fn a_cargo_home_witness_only_excuses_times_at_the_exact_home() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("cargo");
        let registry = home.join("registry");
        fs::create_dir_all(&registry).unwrap();
        let input = registry.join("manifest");
        fs::write(&input, "input").unwrap();
        let cutoff = input
            .ancestors()
            .map(|parent| {
                let stamp = stat(parent).unwrap();
                stamp.st_ctime.max(stamp.st_mtime)
            })
            .max()
            .unwrap()
            + 1;
        let future = SystemTime::UNIX_EPOCH + Duration::from_secs(cutoff.try_into().unwrap());
        let identity = CargoHomeIdentity::from(stat(&home).unwrap());
        File::open(&home).unwrap().set_modified(future).unwrap();
        let mut probe = FifoProbe {
            not_before: (cutoff, 0),
            directories: HashSet::new(),
            objects: HashMap::new(),
            devices: None,
        };
        assert!(probe.check_parents(&input, Some((&home, identity))).is_ok());
        assert!(probe.check_parents(&input, None).is_err());

        File::open(&registry).unwrap().set_modified(future).unwrap();
        let why = probe
            .check_parents(&input, Some((&home, identity)))
            .unwrap_err();
        assert!(why.to_string().starts_with(registry.to_str().unwrap()));
        File::open(&registry)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();

        let mode = stat(&home).unwrap().st_mode & 0o777;
        fs::set_permissions(&home, fs::Permissions::from_mode(mode ^ 0o020)).unwrap();
        let why = probe
            .check_parents(&input, Some((&home, identity)))
            .unwrap_err();
        assert!(why.to_string().contains("Cargo home directory changed"));
    }

    /// A window that starts at `directory`'s last change, as if an entry had come or gone in it
    /// during the check.
    fn changed_during_the_check(directory: &Path, devices: Option<Devices>) -> FifoProbe {
        let found = stat(directory).unwrap();
        FifoProbe {
            not_before: (found.st_ctime, found.st_ctime_nsec as i64)
                .max((found.st_mtime, found.st_mtime_nsec as i64)),
            directories: HashSet::new(),
            objects: HashMap::new(),
            devices,
        }
    }

    const CHECKOUT: &str = "/a-checkout-elsewhere";

    #[test]
    fn a_memory_device_keeps_its_answer_when_the_device_directory_changes() {
        let mut probe = changed_during_the_check(Path::new("/dev"), None);
        for (path, minor) in [("/dev/null", 3), ("/dev/urandom", 9)] {
            let path = Path::new(path);
            let checkout = Path::new(CHECKOUT);
            assert!(
                !probe
                    .is_fifo_opened(checkout, path, None, Some((1, minor)))
                    .unwrap()
            );
            // Without the open's device number, the directory's change refuses the name.
            assert!(probe.is_fifo_opened(checkout, path, None, None).is_err());
        }
    }

    #[test]
    fn a_replaced_memory_device_keeps_the_directory_rule() {
        let checkout = Path::new(CHECKOUT);
        let mut probe = changed_during_the_check(Path::new("/dev"), None);
        // The name now holds another device than the one its open received.
        let null = Path::new("/dev/null");
        assert!(
            probe
                .is_fifo_opened(checkout, null, None, Some((1, 5)))
                .is_err()
        );
        let zero = Path::new("/dev/zero");
        assert!(
            probe
                .is_fifo_opened(checkout, zero, None, Some((1, 3)))
                .is_err()
        );

        let fixture = tempfile::tempdir().unwrap();
        let regular = fixture.path().join("null");
        fs::write(&regular, "").unwrap();
        let devices = Some(Devices::trusting(fixture.path()));
        let mut probe = changed_during_the_check(fixture.path(), devices);
        assert!(
            probe
                .is_fifo_opened(checkout, &regular, None, Some((1, 3)))
                .is_err()
        );
    }

    #[test]
    fn another_device_entry_still_refuses_when_the_device_directory_changes() {
        let checkout = Path::new(CHECKOUT);
        let mut probe = changed_during_the_check(Path::new("/dev"), None);
        for (path, number) in [("/dev/tty", (5, 0)), ("/dev/kmsg", (1, 11))] {
            let path = Path::new(path);
            assert!(
                probe
                    .is_fifo_opened(checkout, path, None, Some(number))
                    .is_err(),
                "{path:?}"
            );
        }
    }
}
