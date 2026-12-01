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
mod tests;
