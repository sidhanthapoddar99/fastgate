//! One timeout and cancellation signal for connecting and exchanging a complete hook frame.

use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy)]
pub(super) struct Deadline<'a> {
    end: Instant,
    stop: Option<&'a AtomicBool>,
}

impl<'a> Deadline<'a> {
    pub(super) fn new(timeout: Duration, stop: Option<&'a AtomicBool>) -> Self {
        Self {
            end: Instant::now() + timeout,
            stop,
        }
    }

    fn next(self) -> io::Result<Duration> {
        if self.stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
            return Err(io::Error::other("the fixture exchange was cancelled"));
        }
        let remaining = self.end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the fixture exchange timed out",
            ));
        }
        Ok(remaining.min(POLL))
    }

    pub(super) fn connect(self, path: &Path) -> io::Result<UnixStream> {
        let addr = SocketAddrUnix::new(path)?;
        let socket = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        loop {
            let delay = self.next()?;
            match net::connect(&socket, &addr) {
                Ok(()) => {
                    let stream = UnixStream::from(socket);
                    stream.set_nonblocking(false)?;
                    return Ok(stream);
                }
                // Linux returns EAGAIN for a full Unix listener backlog.
                Err(rustix::io::Errno::AGAIN) => std::thread::sleep(delay),
                Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

pub(super) struct Bounded<'a> {
    pub(super) stream: UnixStream,
    pub(super) deadline: Deadline<'a>,
}

impl Read for Bounded<'_> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        loop {
            self.stream.set_read_timeout(Some(self.deadline.next()?))?;
            match self.stream.read(data) {
                Err(e) if retry(&e) => continue,
                read => return read,
            }
        }
    }
}

impl Write for Bounded<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        loop {
            self.stream.set_write_timeout(Some(self.deadline.next()?))?;
            match self.stream.write(data) {
                Err(e) if retry(&e) => continue,
                written => return written,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn retry(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_listener_backlog_obeys_the_connect_deadline() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("worker.sock");
        let address = SocketAddrUnix::new(&path).unwrap();
        let listener = net::socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
        net::bind(&listener, &address).unwrap();
        net::listen(&listener, 0).unwrap();
        let queued = UnixStream::connect(&path).unwrap();
        let error = Deadline::new(Duration::from_millis(100), None)
            .connect(&path)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(queued);
    }
}
