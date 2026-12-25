//! Small local files only. Refuse special files, cap the bytes read, and check a monotonic
//! deadline before each nonblocking read. A small pool keeps stalled kernel calls out of the
//! caller's deadline and bounds how many such operations can remain outstanding.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::deadline::MonotonicDeadline;
use crate::io_pool::IoPool;

/// What one read may always take, when its caller has that long.
pub const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// The most that one read may take. A busy machine can hold a read of a small file for seconds,
/// and giving up then would cost a run its result. Past this the kernel is taken as stuck.
const PATIENCE: Duration = Duration::from_secs(10);
pub const MAX_BYTES: usize = 1 << 20;

static READERS: IoPool = IoPool::new("fastgate-read");
static WRITERS: IoPool = IoPool::new("fastgate-queue-write");
static CACHE_WALKERS: IoPool = IoPool::new("fastgate-ram-cache");

/// Test hooks over the queue readers, for the queue's own tests. Only test builds turn them on.
#[cfg(feature = "test-pool")]
pub mod testing {
    use crate::io_pool::Work;
    use std::io;

    /// Puts `job` straight on the queue readers' channel, as a read that a caller already
    /// submitted would sit there, or fails when the channel is full.
    pub fn queue_read(job: Work) -> io::Result<()> {
        match super::READERS.offer(job)? {
            true => Ok(()),
            false => Err(io::Error::other("the queue readers took no job")),
        }
    }

    /// Runs `work` with every bounded read it makes on this thread done on this thread, as a read
    /// already inside a reader is, so a test that holds a short deadline never waits behind
    /// readers that other tests keep busy. Each read still checks its deadline.
    pub fn inline<T>(work: impl FnOnce() -> T) -> T {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                super::IN_READER.set(self.0);
            }
        }
        let _restore = Restore(super::IN_READER.replace(true));
        work()
    }
}

/// A bounded pool owned by one disk observer. Admission never shares these workers with peers.
pub struct DiskWorkers(IoPool);

impl Default for DiskWorkers {
    fn default() -> Self {
        Self(IoPool::new("fastgate-disk"))
    }
}

impl DiskWorkers {
    pub fn submit(&self, end: Instant, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let read = Box::new(move || {
            if Instant::now() < end {
                work();
            }
        });
        match self.0.offer(read)? {
            true => Ok(()),
            false => Err(io::Error::other("disk readers are busy")),
        }
    }
}

thread_local! {
    static CALL_CUTOFF: Cell<Option<MonotonicDeadline>> = const { Cell::new(None) };
    static IN_READER: Cell<bool> = const { Cell::new(false) };
}

/// Project a legacy local budget into the shared monotonic clock once at this boundary.
pub fn within<T>(end: Option<Instant>, work: impl FnOnce() -> T) -> T {
    within_cutoff(end.and_then(MonotonicDeadline::from_instant), work)
}

pub fn within_cutoff<T>(end: Option<MonotonicDeadline>, work: impl FnOnce() -> T) -> T {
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

pub fn remaining(cap: Duration) -> Duration {
    call_cutoff().map_or(cap, |end| end.remaining().min(cap))
}

pub fn call_cutoff() -> Option<MonotonicDeadline> {
    CALL_CUTOFF.get()
}

pub fn call_deadline() -> Option<Instant> {
    call_cutoff().and_then(|end| end.advisory(|| {}))
}

/// Does `read` off this thread. It may take as long as [`read_limit`] says.
pub fn with_deadline<T: Send + 'static>(
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let limit = read_limit(call_cutoff().map(MonotonicDeadline::remaining));
    let limit = MonotonicDeadline::after(limit).expect("bounded read window");
    read_before(limit, read)
}

/// How long one read may take when its caller has `left`: half of it, so the caller can still do
/// what it does without an answer, but [`READ_TIMEOUT`] at least and [`PATIENCE`] at most.
pub fn read_limit(left: Option<Duration>) -> Duration {
    left.map_or(PATIENCE, |left| (left / 2).clamp(READ_TIMEOUT, PATIENCE))
}

pub fn read_before<T: Send + 'static>(
    deadline: MonotonicDeadline,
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
        run(&READERS, deadline, move || {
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

/// A wedged write cannot occupy the workers that keep queue reads healthy. Use the caller's
/// shared startup cutoff all the way through completion, including a queued or in-flight append.
pub fn write_before<T: Send + 'static>(
    deadline: MonotonicDeadline,
    write: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    run(&WRITERS, effective_cutoff(deadline), write)
}

/// Cache walks can stall inside the kernel. Keep them off both the queue readers and the
/// admission transaction, with a bounded number of workers and the caller's absolute cutoff.
pub fn cache_before<T: Send + 'static>(
    deadline: MonotonicDeadline,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    run(&CACHE_WALKERS, effective_cutoff(deadline), work)
}

pub fn effective_cutoff(deadline: MonotonicDeadline) -> MonotonicDeadline {
    call_cutoff().map_or(deadline, |outer| deadline.min(outer))
}

pub fn cutoff_for(end: Instant) -> io::Result<MonotonicDeadline> {
    MonotonicDeadline::from_instant(end)
        .map(effective_cutoff)
        .ok_or_else(read_timeout)
}

/// Runs `work` on `pool` with `deadline` as the cutoff of every bounded call it makes there.
fn run<T: Send + 'static>(
    pool: &IoPool,
    deadline: MonotonicDeadline,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let end = deadline.instant().ok_or_else(read_timeout)?;
    pool.run(end, move || Ok(within_cutoff(Some(deadline), work)))
        .map_err(|why| match why.kind() {
            io::ErrorKind::TimedOut => read_timeout(),
            _ => why,
        })?
}

fn time_left(deadline: MonotonicDeadline) -> io::Result<Duration> {
    let left = deadline.remaining();
    if left.is_zero() {
        Err(read_timeout())
    } else {
        Ok(left)
    }
}

/// The error a bounded call gives once its deadline has passed.
pub fn read_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "read deadline elapsed")
}

pub fn text(path: &Path) -> io::Result<String> {
    let path = path.to_path_buf();
    with_deadline(move || text_now(&path))
}

pub fn missing(path: &Path) -> io::Result<bool> {
    let path = path.to_path_buf();
    with_deadline(move || match path.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    })
}

pub fn text_now(path: &Path) -> io::Result<String> {
    #[cfg(unix)]
    {
        text_at(rustix::fs::CWD, path)
    }
    #[cfg(windows)]
    {
        text_of(crate::fs::file::open_windows(path, true, false)?)
    }
}

#[cfg(unix)]
pub fn text_at(dir: impl std::os::fd::AsFd, path: &Path) -> io::Result<String> {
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
    text_of(file)
}

/// The text of an opened small regular file.
fn text_of(file: File) -> io::Result<String> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    // Inside a reader the cutoff is this read's own, so it has all of it.
    let limit = call_cutoff().map_or(PATIENCE, MonotonicDeadline::remaining);
    String::from_utf8(bytes(&file, MAX_BYTES, limit.min(PATIENCE))?)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn bytes(mut source: impl Read, limit: usize, timeout: Duration) -> io::Result<Vec<u8>> {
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

/// A `Write` sink backed by a `Vec<u8>` that aborts with `WriteZero` before exceeding `limit`.
pub struct BoundedWriter {
    pub buf: Vec<u8>,
    limit: usize,
}

impl BoundedWriter {
    pub fn new(limit: usize, initial_capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(initial_capacity.min(limit)),
            limit,
        }
    }
}

impl io::Write for BoundedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "output exceeded byte limit",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A non-allocating `Write` counter that aborts with `WriteZero` as soon as `written` would
/// exceed `limit`.
pub struct ByteCounter {
    pub written: usize,
    limit: usize,
}

impl ByteCounter {
    pub fn new(limit: usize) -> Self {
        Self { written: 0, limit }
    }
}

impl io::Write for ByteCounter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let next = self.written.saturating_add(data.len());
        if next > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "output exceeded byte limit",
            ));
        }
        self.written = next;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
