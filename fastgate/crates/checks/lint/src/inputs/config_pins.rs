//! Pin native config candidates before admission and check them without reopening any path.

use super::recent::safe;
use super::snapshot::Snapshot;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::io_pool::IoPool;
#[cfg(target_os = "linux")]
use rustix::fd::OwnedFd;
#[cfg(target_os = "linux")]
use rustix::fs::{AtFlags, CWD, Mode, OFlags, ResolveFlags, openat2, statat};
#[cfg(target_os = "linux")]
use rustix::io::Errno;
#[cfg(target_os = "linux")]
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

static READER: IoPool = IoPool::new("fastgate-config");
const PIN_WAIT: Duration = Duration::from_secs(2);
const ADMISSION_WAIT: Duration = Duration::from_millis(200);

pub(crate) struct ConfigPins(Arc<[Pin]>);

#[cfg(target_os = "linux")]
enum Pin {
    File { file: File, identity: Identity },
    Absent { dir: Arc<OwnedFd>, name: OsString },
}

impl ConfigPins {
    pub(crate) fn take<'a>(
        root: &Path,
        configs: impl IntoIterator<Item = &'a String>,
        baseline: &Snapshot,
        deadline: Instant,
    ) -> io::Result<Self> {
        let expected = configs
            .into_iter()
            .map(|name| {
                let stamp = baseline.expected(name).ok_or_else(changed)?;
                Ok((root.join(name), stamp.clone()))
            })
            .collect::<io::Result<Vec<_>>>()?;
        READER.run(deadline.min(Instant::now() + PIN_WAIT), move || {
            #[cfg(target_os = "linux")]
            let mut dirs = BTreeMap::new();
            #[cfg(not(target_os = "linux"))]
            let mut dirs = ();
            let pins = expected
                .into_iter()
                .map(|(path, identity)| Pin::open(&path, identity, &mut dirs))
                .collect::<io::Result<Vec<_>>>()?;
            Ok(Self(pins.into()))
        })
    }

    pub(crate) fn verify(&self, deadline: Instant) -> io::Result<()> {
        self.verify_with(deadline, |pins| pins.iter().try_for_each(Pin::verify))
    }

    fn verify_with(
        &self,
        deadline: Instant,
        check: impl FnOnce(&[Pin]) -> io::Result<()> + Send + 'static,
    ) -> io::Result<()> {
        let pins = Arc::clone(&self.0);
        READER.run(deadline.min(Instant::now() + ADMISSION_WAIT), move || {
            check(&pins)
        })
    }
}

#[cfg(target_os = "linux")]
impl Pin {
    fn open(
        path: &Path,
        expected: Option<Identity>,
        dirs: &mut BTreeMap<PathBuf, Arc<OwnedFd>>,
    ) -> io::Result<Self> {
        let pin = match expected {
            Some(identity) => Self::File {
                file: open(path, OFlags::empty())?.into(),
                identity,
            },
            None => Self::absent(path, dirs)?,
        };
        pin.verify()?;
        Ok(pin)
    }

    fn absent(path: &Path, dirs: &mut BTreeMap<PathBuf, Arc<OwnedFd>>) -> io::Result<Self> {
        // The candidate's own path resolves the system's links among its ancestors, such as
        // `/bin` for `/bin/<config>`, which its parent, opened alone, would keep as a link.
        let path = fastgate_base::fs::inspect::system_resolved(path)?;
        for missing in path.ancestors() {
            let parent = missing.parent().ok_or_else(changed)?;
            let name = missing.file_name().ok_or_else(changed)?;
            let dir = match dirs.get(parent) {
                Some(dir) => Arc::clone(dir),
                None => match open(parent, OFlags::DIRECTORY) {
                    Ok(fd) => {
                        let dir = Arc::new(fd);
                        dirs.insert(parent.to_owned(), Arc::clone(&dir));
                        dir
                    }
                    Err(Errno::NOENT) => continue,
                    Err(error) => return Err(error.into()),
                },
            };
            return Ok(Self::Absent {
                dir,
                name: name.to_owned(),
            });
        }
        Err(changed())
    }

    fn verify(&self) -> io::Result<()> {
        match self {
            Self::File { file, identity } => {
                let current = file.metadata()?;
                if current.is_file() && *identity == Identity::from(&current) {
                    Ok(())
                } else {
                    Err(changed())
                }
            }
            Self::Absent { dir, name } => {
                match statat(dir.as_ref(), name, AtFlags::SYMLINK_NOFOLLOW) {
                    Err(Errno::NOENT) => Ok(()),
                    Err(error) => Err(error.into()),
                    Ok(_) => Err(changed()),
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn open(path: &Path, flags: OFlags) -> rustix::io::Result<OwnedFd> {
    safe(path).map_err(|_| Errno::INVAL)?;
    // `NO_SYMLINKS` refuses every link, so the system's own ancestor links, such as `/bin`, which
    // only root can change, are resolved first.
    let path = fastgate_base::fs::inspect::system_resolved(path)
        .map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::INVAL))?;
    openat2(
        CWD,
        &path,
        flags | OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
}

#[cfg(not(target_os = "linux"))]
struct Pin {
    path: PathBuf,
    expected: Option<Identity>,
    file: Option<File>,
}

#[cfg(not(target_os = "linux"))]
impl Pin {
    fn open(path: &Path, expected: Option<Identity>, _: &mut ()) -> io::Result<Self> {
        safe(path).map_err(|_| io::ErrorKind::InvalidInput)?;
        let file = match expected {
            Some(_) => Some(super::verified::open(path)?),
            None => None,
        };
        let pin = Self {
            path: path.to_owned(),
            expected,
            file,
        };
        pin.verify()?;
        Ok(pin)
    }

    fn verify(&self) -> io::Result<()> {
        use fastgate_base::fs::inspect;

        match (&self.file, &self.expected, inspect::absolute(&self.path)?) {
            (None, None, None) => Ok(()),
            (Some(pin), Some(expected), Some(meta))
                if meta.is_file()
                    && Identity::from_file(pin)? == *expected
                    && Identity::from_path(&self.path, &meta)? == *expected =>
            {
                Ok(())
            }
            _ => Err(changed()),
        }
    }
}

fn changed() -> io::Error {
    io::Error::other("the config candidate differs from its baseline")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, mpsc};

    /// A config candidate directly below a link the system put in `/` pins whether it is there or
    /// not: a present file by its identity, an absent one by its resolved folder.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_candidate_behind_a_system_link_pins_present_and_absent() {
        let Some(present) = super::super::verified::tests::file_behind_a_root_link() else {
            return;
        };
        let identity = Identity::from_path(&present, &std::fs::metadata(&present).unwrap());
        let mut dirs = BTreeMap::new();
        Pin::open(&present, Some(identity.unwrap()), &mut dirs).expect("a present candidate");
        let absent = present.with_file_name("fastgate-absent-config.toml");
        Pin::open(&absent, None, &mut dirs).expect("an absent candidate");
    }

    #[test]
    fn a_stalled_config_stat_refuses_exec_and_releases_admission() {
        let project = tempfile::tempdir().unwrap();
        let configs = ["mypy.ini".to_owned()];
        std::fs::write(project.path().join(&configs[0]), "[mypy]\n").unwrap();
        let baseline = Snapshot::take(project.path(), &configs).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let pins = ConfigPins::take(project.path(), &configs, &baseline, deadline).unwrap();
        let admission = Mutex::new(());
        let (started, reading) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let (done, finished) = mpsc::channel();

        let result = {
            let _admission = admission.lock().unwrap();
            pins.verify_with(deadline, move |pins| {
                started.send(()).unwrap();
                wait.recv().unwrap();
                let checked = pins.iter().try_for_each(Pin::verify);
                done.send(()).unwrap();
                checked
            })
        };
        reading
            .try_recv()
            .expect("the final stat entered the reader");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        let _next = admission.try_lock().expect("another invocation can enter");
        assert_eq!(finished.try_recv(), Err(mpsc::TryRecvError::Empty));
        resume.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}
