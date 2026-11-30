//! Small local files only. Refuse special files, cap the bytes read, and check a monotonic
//! deadline before each nonblocking read. A small pool keeps stalled kernel calls out of the
//! caller's deadline and bounds how many such operations can remain outstanding.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const MAX_BYTES: usize = 1 << 20;

type Job = Box<dyn FnOnce() + Send>;
type Readers = mpsc::SyncSender<Job>;

fn pool<'a>(storage: &'a OnceLock<io::Result<Readers>>, name: &str) -> io::Result<&'a Readers> {
    storage
        .get_or_init(|| {
            let (send, receive) = mpsc::sync_channel::<Job>(32);
            let receive = Arc::new(Mutex::new(receive));
            for _ in 0..2 {
                let receive = Arc::clone(&receive);
                std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || {
                        loop {
                            let next = receive.lock().ok().and_then(|rx| rx.recv().ok());
                            let Some(job) = next else { return };
                            job();
                        }
                    })?;
            }
            Ok(send)
        })
        .as_ref()
        .map_err(|e| io::Error::other(format!("queue readers could not be started: {e}")))
}

fn readers() -> io::Result<&'static Readers> {
    static READERS: OnceLock<io::Result<Readers>> = OnceLock::new();
    pool(&READERS, "fast-gate-read")
}

/// A bounded pool owned by one disk observer. Admission never shares these workers with peers.
#[derive(Default)]
pub(crate) struct DiskWorkers(OnceLock<io::Result<Readers>>);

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
        pool(&self.0, "fast-gate-disk")?
            .try_send(read)
            .map_err(|_| io::Error::other("disk readers are busy"))
    }
}

thread_local! {
    static CALL_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Bound all queue reads in this synchronous operation, including its nested probes.
pub(crate) fn within<T>(end: Option<Instant>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CALL_DEADLINE.set(self.0);
        }
    }
    let previous = CALL_DEADLINE.get();
    let next = match (previous, end) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let _restore = Restore(CALL_DEADLINE.replace(next));
    work()
}

pub(crate) fn remaining(cap: Duration) -> Duration {
    CALL_DEADLINE.get().map_or(cap, |end| {
        end.saturating_duration_since(Instant::now()).min(cap)
    })
}

pub(crate) fn with_deadline<T: Send + 'static>(
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (send, receive) = mpsc::sync_channel(1);
    let start = Instant::now();
    let cap = remaining(READ_TIMEOUT);
    let job = Box::new(move || {
        if start.elapsed() < cap {
            let _ = send.send(read());
        }
    });
    readers()?
        .try_send(job)
        .map_err(|_| io::Error::other("queue readers are busy"))?;
    receive
        .recv_timeout(cap.saturating_sub(start.elapsed()))
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "read deadline elapsed"))?
}

pub(crate) fn text(path: &Path) -> io::Result<String> {
    let path = path.to_path_buf();
    with_deadline(move || text_now(&path))
}

pub(crate) fn text_now(path: &Path) -> io::Result<String> {
    let flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::CLOEXEC;
    let file = File::from(rustix::fs::open(path, flags, rustix::fs::Mode::empty())?);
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
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        if Instant::now() >= deadline {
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
mod tests {
    use super::*;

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
