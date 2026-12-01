//! Small local files only. Refuse special files, cap the bytes read, and check a monotonic
//! deadline before each nonblocking read. A small pool keeps stalled kernel calls out of the
//! caller's deadline and bounds how many such operations can remain outstanding.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

pub(crate) use fast_gate_process::deadline::MonotonicDeadline;

pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const MAX_BYTES: usize = 1 << 20;
const POOL_THREADS: usize = 2;
const BACKLOG: usize = 32;

type Job = Box<dyn FnOnce() + Send>;
type Workers = mpsc::SyncSender<Job>;
type Space = (Mutex<()>, Condvar);
static QUEUE_SPACE: Space = (Mutex::new(()), Condvar::new());

fn pool<'a>(
    storage: &'a OnceLock<io::Result<Workers>>,
    name: &str,
    space: Option<&'static Space>,
) -> io::Result<&'a Workers> {
    storage
        .get_or_init(|| {
            let (send, receive) = mpsc::sync_channel::<Job>(BACKLOG);
            let receive = Arc::new(Mutex::new(receive));
            for _ in 0..POOL_THREADS {
                let receive = Arc::clone(&receive);
                std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || {
                        loop {
                            let next = receive.lock().ok().and_then(|rx| rx.recv().ok());
                            let Some(job) = next else { return };
                            if let Some((lock, available)) = space {
                                // Coordinate the notification with the predicate check in submit.
                                let _space = lock
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                available.notify_all();
                            }
                            job();
                        }
                    })?;
            }
            Ok(send)
        })
        .as_ref()
        .map_err(|e| io::Error::other(format!("{name} workers could not be started: {e}")))
}

fn readers() -> io::Result<&'static Workers> {
    static READERS: OnceLock<io::Result<Workers>> = OnceLock::new();
    pool(&READERS, "fast-gate-read", Some(&QUEUE_SPACE))
}

/// A bounded pool owned by one disk observer. Admission never shares these workers with peers.
#[derive(Default)]
pub(crate) struct DiskWorkers(OnceLock<io::Result<Workers>>);

impl DiskWorkers {
    pub(crate) fn submit(
        &self,
        end: Instant,
        work: impl FnOnce() + Send + 'static,
    ) -> io::Result<()> {
        let read = Box::new(move || {
            if Instant::now() < end {
                work();
            }
        });
        pool(&self.0, "fast-gate-disk", None)?
            .try_send(read)
            .map_err(|_| io::Error::other("disk readers are busy"))
    }
}

thread_local! {
    static CALL_CUTOFF: Cell<Option<MonotonicDeadline>> = const { Cell::new(None) };
    static IN_READER: Cell<bool> = const { Cell::new(false) };
}

/// Project a legacy local budget into the shared monotonic clock once at this boundary.
pub(crate) fn within<T>(end: Option<Instant>, work: impl FnOnce() -> T) -> T {
    within_cutoff(end.and_then(MonotonicDeadline::from_instant), work)
}

pub(crate) fn within_cutoff<T>(end: Option<MonotonicDeadline>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<MonotonicDeadline>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CALL_CUTOFF.set(self.0);
        }
    }
    let previous = CALL_CUTOFF.get();
    let next = match (previous, end) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let _restore = Restore(CALL_CUTOFF.replace(next));
    work()
}

pub(crate) fn remaining(cap: Duration) -> Duration {
    call_cutoff().map_or(cap, |end| end.remaining().min(cap))
}

pub(crate) fn call_cutoff() -> Option<MonotonicDeadline> {
    CALL_CUTOFF.get()
}

pub(crate) fn call_deadline() -> Option<Instant> {
    call_cutoff().and_then(|end| end.advisory(|| {}))
}

pub(crate) fn with_deadline<T: Send + 'static>(
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let cap = MonotonicDeadline::after(READ_TIMEOUT).expect("bounded read window");
    read_before(call_cutoff().map_or(cap, |cutoff| cutoff.min(cap)), read)
}

pub(crate) fn read_before<T: Send + 'static>(
    deadline: MonotonicDeadline,
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    read_on(deadline, readers, &QUEUE_SPACE, read)
}

/// Optional recorder scans cannot occupy the readers used for admission.
pub(crate) fn pressure_before<T: Send + 'static>(
    deadline: MonotonicDeadline,
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    static PRESSURE: OnceLock<io::Result<Workers>> = OnceLock::new();
    static SPACE: Space = (Mutex::new(()), Condvar::new());
    let pressure = || pool(&PRESSURE, "fast-gate-pressure-read", Some(&SPACE));
    read_on(deadline, pressure, &SPACE, read)
}

fn read_on<T: Send + 'static>(
    deadline: MonotonicDeadline,
    workers: impl FnOnce() -> io::Result<&'static Workers>,
    space: &Space,
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    within_cutoff(Some(deadline), || {
        let deadline = call_cutoff().expect("read cutoff");
        if IN_READER.get() {
            time_left(deadline)?;
            let result = read();
            time_left(deadline)?;
            return result;
        }
        run(workers()?, space, deadline, move || {
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    IN_READER.set(false);
                }
            }
            IN_READER.set(true);
            let _reset = Reset;
            read()
        })
    })
}

/// A wedged lane write cannot occupy the workers that keep queue reads healthy. Use the caller's
/// shared startup cutoff all the way through completion, including a queued or in-flight append.
pub(crate) fn write_before<T: Send + 'static>(
    deadline: MonotonicDeadline,
    write: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    static WRITERS: OnceLock<io::Result<Workers>> = OnceLock::new();
    static SPACE: Space = (Mutex::new(()), Condvar::new());
    let writers = pool(&WRITERS, "fast-gate-lane-write", Some(&SPACE))?;
    run(writers, &SPACE, effective_cutoff(deadline), write)
}

/// Cache walks can stall inside the kernel. Keep them off both the queue readers and the
/// admission transaction, with a bounded number of workers and the caller's absolute cutoff.
pub(crate) fn cache_before<T: Send + 'static>(
    deadline: MonotonicDeadline,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    static WORKERS: OnceLock<io::Result<Workers>> = OnceLock::new();
    static SPACE: Space = (Mutex::new(()), Condvar::new());
    let workers = pool(&WORKERS, "fast-gate-ram-cache", Some(&SPACE))?;
    run(workers, &SPACE, effective_cutoff(deadline), work)
}

pub(crate) fn effective_cutoff(deadline: MonotonicDeadline) -> MonotonicDeadline {
    call_cutoff().map_or(deadline, |outer| deadline.min(outer))
}

pub(crate) fn cutoff_for(end: Instant) -> io::Result<MonotonicDeadline> {
    MonotonicDeadline::from_instant(end)
        .map(effective_cutoff)
        .ok_or_else(read_timeout)
}

fn run<T: Send + 'static>(
    workers: &Workers,
    space: &Space,
    deadline: MonotonicDeadline,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (send, receive) = mpsc::sync_channel(1);
    let job = Box::new(move || {
        if !deadline.remaining().is_zero() {
            let _ = send.send(within_cutoff(Some(deadline), work));
        }
    });
    submit(workers, space, job, deadline)?;
    let result = receive
        .recv_timeout(time_left(deadline)?)
        .map_err(|_| read_timeout())?;
    time_left(deadline)?;
    result
}

/// Wait for a worker slot using the same deadline as the operation itself.
fn submit(
    workers: &Workers,
    space: &Space,
    mut job: Job,
    deadline: MonotonicDeadline,
) -> io::Result<()> {
    let (lock, available) = space;
    let mut space = lock
        .lock()
        .map_err(|_| io::Error::other("queue worker capacity could not be checked"))?;
    loop {
        let left = time_left(deadline)?;
        match workers.try_send(job) {
            Ok(()) => return Ok(()),
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "queue workers stopped",
                ));
            }
            Err(mpsc::TrySendError::Full(pending)) => job = pending,
        }
        space = available
            .wait_timeout(space, left)
            .map_err(|_| io::Error::other("queue worker capacity could not be checked"))?
            .0;
    }
}

fn time_left(deadline: MonotonicDeadline) -> io::Result<Duration> {
    let left = deadline.remaining();
    if left.is_zero() {
        Err(read_timeout())
    } else {
        Ok(left)
    }
}

fn read_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "read deadline elapsed")
}

pub(crate) fn text(path: &Path) -> io::Result<String> {
    let path = path.to_path_buf();
    with_deadline(move || text_now(&path))
}

pub(crate) fn missing(path: &Path) -> io::Result<bool> {
    let path = path.to_path_buf();
    with_deadline(move || match path.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    })
}

/// Read a counter while the worker is inside the queue's existing filesystem cutoff.
pub(crate) fn retirement_file(
    group: &rustix::fd::OwnedFd,
    name: &str,
) -> io::Result<Option<String>> {
    fast_gate_process::cgroup::retirement_file(group, name, call_cutoff().ok_or_else(read_timeout)?)
}

pub(crate) fn text_now(path: &Path) -> io::Result<String> {
    text_at(rustix::fs::CWD, path)
}

pub(crate) fn text_at(dir: impl std::os::fd::AsFd, path: &Path) -> io::Result<String> {
    let flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::CLOEXEC;
    let file = File::from(rustix::fs::openat(
        dir,
        path,
        flags,
        rustix::fs::Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    String::from_utf8(bytes(&file, MAX_BYTES, READ_TIMEOUT)?)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub(crate) fn bytes(mut source: impl Read, limit: usize, timeout: Duration) -> io::Result<Vec<u8>> {
    let cap = MonotonicDeadline::after(timeout).ok_or_else(read_timeout)?;
    let deadline = call_cutoff().map_or(cap, |outer| cap.min(outer));
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        if deadline.expired() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "read deadline elapsed",
            ));
        }
        let size = chunk.len().min(limit + 1 - bytes.len());
        match source.read(&mut chunk[..size]) {
            Ok(0) => return Ok(bytes),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
        if bytes.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("larger than {limit} bytes"),
            ));
        }
    }
}

#[cfg(test)]
pub(crate) mod stalls;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_reader_queue_preserves_concurrent_peak_samples() {
        // Saturate only this fixture's process-wide pool. Other tests keep their own readers.
        const CHILD: &str = "FG_READER_LOAD_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().expect("test program"))
                .args([
                    "--exact",
                    "bounded_io::tests::a_full_reader_queue_preserves_concurrent_peak_samples",
                ])
                .env(CHILD, "1")
                .output()
                .expect("isolated reader fixture");
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let dir = tempfile::tempdir().expect("private store");
        let store = crate::Store::at(dir.path()).expect("store");
        use crate::model::Class;
        let readers = readers().expect("pool");
        let release = Arc::new(std::sync::Barrier::new(POOL_THREADS + 1));
        let (ready, started) = mpsc::sync_channel(POOL_THREADS);
        for _ in 0..POOL_THREADS {
            let (blocked, ready) = (Arc::clone(&release), ready.clone());
            readers
                .try_send(Box::new(move || {
                    ready.send(()).expect("started receiver");
                    blocked.wait();
                }))
                .expect("occupy a reader");
        }
        for _ in 0..POOL_THREADS {
            started.recv_timeout(READ_TIMEOUT).expect("reader occupied");
        }
        for _ in 0..BACKLOG {
            readers.try_send(Box::new(|| {})).expect("fill the queue");
        }
        let ready = std::sync::Barrier::new(5);
        std::thread::scope(|scope| {
            let (ready, store) = (&ready, &store);
            let writers: Vec<_> = (1..=4u64)
                .map(|peak| {
                    scope.spawn(move || {
                        ready.wait();
                        store.record_run(
                            "project",
                            "target",
                            Class::Suite,
                            crate::history::Measured {
                                at_ms: peak,
                                peak: peak << 20,
                                cpu_usec: None,
                                wall_ms: 1,
                            },
                        )
                    })
                })
                .collect();
            ready.wait();
            let expired = within(Some(Instant::now() + Duration::from_millis(100)), || {
                with_deadline(|| -> io::Result<()> {
                    panic!("a read past the deadline must never start")
                })
            });
            release.wait();
            for writer in writers {
                writer
                    .join()
                    .expect("writer")
                    .expect("save peak despite the full reader queue");
            }
            assert_eq!(
                expired.expect_err("the queue stayed full").kind(),
                io::ErrorKind::TimedOut
            );
        });
        let history = store
            .estimate("project", "target", Class::Suite)
            .expect("read saved samples")
            .expect("history");
        assert_eq!(history.runs, 4);
        assert_eq!(history.memory, 7 << 20, "4 MiB peak plus 3 MiB spread");
    }

    #[test]
    fn blocked_writers_keep_owned_cgroup_probes_available() {
        let _serial = stalls::serial();
        let dir = tempfile::tempdir().expect("fixture cgroup");
        std::fs::write(dir.path().join("cgroup.events"), "populated 0\n").unwrap();
        let stat = rustix::fs::stat(dir.path()).unwrap();
        let ownership = crate::scope::SliceOwnership::Owned {
            device: stat.st_dev,
            inode: stat.st_ino,
            invocation: "fixture".into(),
        };
        let mut held = Vec::new();
        let mut callers = Vec::new();
        for _ in 0..POOL_THREADS {
            let (seen, caller, release) = withheld_write();
            seen.recv_timeout(READ_TIMEOUT).expect("writer occupied");
            callers.push(caller);
            held.push(release);
        }
        for caller in callers {
            assert_eq!(
                caller.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::TimedOut
            );
        }
        assert_eq!(
            crate::store::owned_presence(dir.path(), &ownership),
            crate::store::Presence::Retiring
        );
        std::fs::remove_file(dir.path().join("cgroup.events")).unwrap();
        std::fs::remove_dir(dir.path()).unwrap();
        assert_eq!(
            crate::store::owned_presence(dir.path(), &ownership),
            crate::store::Presence::Absent
        );
        for release in held {
            release.send(()).expect("the writes are still held");
        }
    }

    fn withheld_write() -> (
        mpsc::Receiver<()>,
        std::thread::JoinHandle<io::Result<()>>,
        mpsc::Sender<()>,
    ) {
        let (entered, seen) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let caller = std::thread::spawn(move || {
            write_before(
                MonotonicDeadline::after(Duration::from_millis(450)).unwrap(),
                move || {
                    entered.send(()).unwrap();
                    held.recv_timeout(Duration::from_secs(5))
                        .map_err(io::Error::other)
                },
            )
        });
        (seen, caller, release)
    }

    #[test]
    fn stalled_recorder_reads_leave_the_admission_pool_available() {
        let _serial = stalls::serial();
        let (entered, ready) = mpsc::channel();
        let mut stalled = Vec::new();
        for _ in 0..POOL_THREADS {
            let entered = entered.clone();
            let (release, hold) = mpsc::channel();
            let caller = std::thread::spawn(move || {
                let deadline = MonotonicDeadline::after(Duration::from_secs(10)).unwrap();
                pressure_before(deadline, move || {
                    with_deadline(move || {
                        entered.send(()).unwrap();
                        hold.recv_timeout(Duration::from_secs(10))
                            .map_err(io::Error::other)
                    })
                })
            });
            stalled.push((release, caller));
            ready.recv_timeout(READ_TIMEOUT).expect("recorder worker entered");
        }
        assert_eq!(with_deadline(|| Ok(7)).unwrap(), 7);
        for (release, caller) in stalled {
            release.send(()).unwrap();
            caller.join().unwrap().unwrap();
        }
    }

    #[test]
    fn a_read_does_not_retry_past_its_deadline() {
        struct Interrupted(Instant);
        impl Read for Interrupted {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                if self.0.elapsed() >= Duration::from_millis(100) {
                    Ok(0)
                } else {
                    Err(io::ErrorKind::Interrupted.into())
                }
            }
        }
        let e = bytes(Interrupted(Instant::now()), 256, Duration::from_millis(10))
            .expect_err("interruptions did not block the caller");
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }
}
