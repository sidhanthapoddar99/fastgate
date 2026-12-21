//! Pin native config candidates before admission and check them without reopening any path.

use super::recent::safe;
use super::snapshot::Snapshot;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::io_pool::IoPool;
#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{AtFlags, statat};
#[cfg(unix)]
use rustix::io::Errno;
#[cfg(unix)]
use std::collections::BTreeMap;
#[cfg(unix)]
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

#[cfg(unix)]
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
            #[cfg(unix)]
            let mut dirs = BTreeMap::new();
            #[cfg(not(unix))]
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

#[cfg(unix)]
impl Pin {
    /// Pins a present candidate by its open file, and an absent one by the folder where it would
    /// be, each reached through the system's own links only. Absent candidates in one folder share
    /// its handle.
    fn open(
        path: &Path,
        expected: Option<Identity>,
        dirs: &mut BTreeMap<PathBuf, Arc<OwnedFd>>,
    ) -> io::Result<Self> {
        safe(path).map_err(|_| io::ErrorKind::InvalidInput)?;
        let pin = match expected {
            Some(identity) => Self::File {
                file: super::verified::open(path)?,
                identity,
            },
            None => {
                let reached = fastgate_base::fs::reach::reach(path)?;
                let dir = dirs
                    .entry(reached.folder_path)
                    .or_insert_with(|| Arc::new(reached.folder));
                Self::Absent {
                    dir: Arc::clone(dir),
                    name: reached.name,
                }
            }
        };
        pin.verify()?;
        Ok(pin)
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

#[cfg(not(unix))]
struct Pin {
    path: PathBuf,
    expected: Option<Identity>,
    file: Option<File>,
}

#[cfg(not(unix))]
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
    #[cfg(unix)]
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
