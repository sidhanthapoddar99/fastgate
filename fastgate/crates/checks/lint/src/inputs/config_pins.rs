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
/// What the quick check inside the start gate may take, because every start on the machine waits
/// for that gate.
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
        patiently(&READER, deadline, &stopping, move || {
            let expected = expected.clone();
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

    /// Checks the pins outside any gate: it may take its time, as a read does.
    pub(crate) fn verify(&self, deadline: Instant) -> io::Result<()> {
        self.verify_on(&READER, deadline, &stopping)
    }

    fn verify_on(
        &self,
        pool: &IoPool,
        deadline: Instant,
        stopped: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let pins = Arc::clone(&self.0);
        patiently(pool, deadline, stopped, move || {
            pins.iter().try_for_each(Pin::verify)
        })
    }

    /// Runs `gate` with the pins' quick check, which runs inside it. The gate is held by every
    /// start on the machine, so the check there may take only a moment. An answer that comes too
    /// late there is no change: `gate` has let go by the time it returns, the pins are checked
    /// again outside it, and `gate` runs again, while `deadline` lasts and the program does not
    /// stop. `changed` gives the gate's error for pins that no longer match.
    pub(crate) fn within_gate<E>(
        &self,
        deadline: Instant,
        gate: impl FnMut(&mut dyn FnMut() -> io::Result<()>) -> Result<(), E>,
        changed: impl Fn() -> E,
    ) -> Result<(), E> {
        self.within_gate_with(
            |pins| pins.verify_with(deadline, |pins| pins.iter().try_for_each(Pin::verify)),
            |pins| pins.verify(deadline),
            gate,
            changed,
        )
    }

    /// `held` is the quick check inside the gate, and `outside` the patient one between two
    /// entries, which ends at the deadline or when the program stops.
    fn within_gate_with<E>(
        &self,
        held: impl Fn(&Self) -> io::Result<()>,
        outside: impl Fn(&Self) -> io::Result<()>,
        mut gate: impl FnMut(&mut dyn FnMut() -> io::Result<()>) -> Result<(), E>,
        changed: impl Fn() -> E,
    ) -> Result<(), E> {
        loop {
            let late = std::cell::Cell::new(false);
            let result = gate(&mut || {
                held(self).inspect_err(|e| late.set(e.kind() == io::ErrorKind::TimedOut))
            });
            if result.is_ok() || !late.get() {
                return result;
            }
            // Outside the gate a slow disk keeps no other start waiting.
            outside(self).map_err(|_| changed())?;
        }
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

/// Whether the program stops or may start nothing more. A start holds the program's launch lock
/// while it checks its pins, and a stop waits for that lock, so no wait for a pin may outlast it.
fn stopping() -> bool {
    fastgate_exec::process::owned::stopping() || fastgate_exec::process::owned::launches_blocked()
}

/// Runs `work` on `pool`. Each ask may take what a read gets with the time left until `deadline`,
/// and an answer that comes too late is asked again while the time lasts, because a busy machine
/// can hold a read of a small file for seconds. It ends with `Interrupted` once `stopped` says so.
fn patiently<T: Send + 'static>(
    pool: &IoPool,
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
    work: impl Fn() -> io::Result<T> + Send + Sync + 'static,
) -> io::Result<T> {
    let work = Arc::new(work);
    loop {
        let now = Instant::now();
        let left = deadline.saturating_duration_since(now);
        let ask = Arc::clone(&work);
        let end = deadline.min(now + fastgate_base::bounded_io::read_limit(Some(left)));
        match pool.run_unless(end, stopped, move || ask()) {
            Err(e) if e.kind() == io::ErrorKind::TimedOut && Instant::now() < deadline => {}
            answer => return answer,
        }
    }
}

fn changed() -> io::Error {
    io::Error::other("the config candidate differs from its baseline")
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::sync::lock;
    use std::sync::{Mutex, mpsc};

    /// The pins of one present config, in `project`, with a deadline that leaves time to spare.
    fn pinned(project: &Path) -> (ConfigPins, Instant) {
        let configs = ["mypy.ini".to_owned()];
        std::fs::write(project.join(&configs[0]), "[mypy]\n").unwrap();
        let baseline = Snapshot::take(project, &configs).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let pins = ConfigPins::take(project, &configs, &baseline, deadline).unwrap();
        (pins, deadline)
    }

    /// A read that a busy machine holds past two seconds still gives its answer, because it may
    /// take the time that is left. Each test that holds a read has a pool of its own, so it never
    /// takes the workers of another test.
    #[test]
    fn a_config_read_held_past_two_seconds_still_answers() {
        static POOL: IoPool = IoPool::new("fastgate-test-held");
        let (release, held) = mpsc::channel::<()>();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2500));
            release.send(()).unwrap();
        });
        let held = Mutex::new(held);
        let deadline = Instant::now() + Duration::from_secs(30);
        let answer = patiently(&POOL, deadline, &|| false, move || {
            lock(&held).recv().unwrap();
            Ok(7)
        });
        assert_eq!(answer.unwrap(), 7);
        releaser.join().unwrap();
    }

    /// A read that comes too late is asked again, and the answer of the second ask counts.
    #[test]
    fn a_late_config_read_is_asked_again() {
        static POOL: IoPool = IoPool::new("fastgate-test-late");
        let (release, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = Arc::clone(&asked);
        let deadline = Instant::now() + Duration::from_secs(5);
        let answer = patiently(&POOL, deadline, &|| false, move || {
            if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                // The first ask never answers before the test lets it go.
                lock(&held).recv().unwrap();
            }
            Ok(())
        });
        release.send(()).unwrap();
        answer.expect("the second ask answers");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// A late answer inside the gate lets the gate go, and the gate is entered again; a changed
    /// config ends it at once.
    #[test]
    fn a_late_check_inside_the_gate_lets_it_go_and_comes_back() {
        let project = tempfile::tempdir().unwrap();
        let (pins, deadline) = pinned(project.path());
        let gate = Mutex::new(());
        let (entered, held) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let late_once = |_: &ConfigPins| {
            held.set(held.get() + 1);
            if held.get() == 1 {
                Err(io::ErrorKind::TimedOut.into())
            } else {
                Ok(())
            }
        };
        let enter = |check: &mut dyn FnMut() -> io::Result<()>| {
            let _gate = gate.try_lock().expect("nothing else holds the gate");
            entered.set(entered.get() + 1);
            check().map_err(|_| "changed")
        };
        let outside = |pins: &ConfigPins| pins.verify(deadline);
        pins.within_gate_with(late_once, outside, enter, || "changed")
            .expect("the second check answers");
        assert_eq!((entered.get(), held.get()), (2, 2));

        entered.set(0);
        let differs = |_: &ConfigPins| Err(changed());
        let result = pins.within_gate_with(differs, outside, enter, || "changed");
        assert_eq!((result, entered.get()), (Err("changed"), 1));

        // A stop between two entries ends the start; the gate is not entered again.
        entered.set(0);
        held.set(0);
        let stopped = |_: &ConfigPins| Err(io::ErrorKind::Interrupted.into());
        let result = pins.within_gate_with(late_once, stopped, enter, || "changed");
        assert_eq!((result, entered.get()), (Err("changed"), 1));
    }

    /// A stop of the program ends a wait for a pin read that does not answer.
    #[test]
    fn a_stop_ends_a_held_config_read() {
        static POOL: IoPool = IoPool::new("fastgate-test-stopped");
        let (entered, inside) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let stopper = std::thread::spawn(move || {
            inside.recv().unwrap();
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        let stopped = || stop.load(std::sync::atomic::Ordering::SeqCst);
        let answer = patiently(&POOL, deadline, &stopped, move || {
            entered.send(()).unwrap();
            lock(&held).recv().unwrap();
            Ok(())
        });
        assert_eq!(answer.unwrap_err().kind(), io::ErrorKind::Interrupted);
        release.send(()).unwrap();
        stopper.join().unwrap();
    }

    /// Once the deadline passed, a late answer inside the gate ends the start.
    #[test]
    fn a_late_check_inside_the_gate_ends_at_the_deadline() {
        let project = tempfile::tempdir().unwrap();
        let (pins, _) = pinned(project.path());
        let entered = std::cell::Cell::new(0);
        let late = |_: &ConfigPins| Err(io::ErrorKind::TimedOut.into());
        let enter = |check: &mut dyn FnMut() -> io::Result<()>| {
            entered.set(entered.get() + 1);
            check().map_err(|_| "changed")
        };
        let passed = Instant::now();
        let outside = |pins: &ConfigPins| pins.verify(passed);
        let result = pins.within_gate_with(late, outside, enter, || "changed");
        assert_eq!((result, entered.get()), (Err("changed"), 1));
    }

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
