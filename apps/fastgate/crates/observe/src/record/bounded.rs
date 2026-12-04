//! A trace pipe is cancellable even if someone keeps its writer open.

use super::mode::Setup;
use crate::trace;
use nix::{fcntl::OFlag, unistd::pipe2};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{OFlags, fcntl_setfl},
    io::Errno,
};
use std::{
    fs::File,
    io::{self, BufReader, Read, Write},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, RecvTimeoutError, sync_channel},
    thread,
    time::Instant,
};

pub(super) struct TraceReader {
    result: Receiver<io::Result<trace::Parsed>>,
    // Closing this endpoint wakes a reader blocked in poll, including after early launcher failure.
    _cancel: OwnedFd,
}

impl TraceReader {
    pub fn start(
        cwd: PathBuf,
        scratch: Option<PathBuf>,
        setup: Setup,
    ) -> io::Result<(OwnedFd, Self)> {
        let (rd, writer) = pipe2(OFlag::O_CLOEXEC)?;
        let (cancelled, cancel) = pipe2(OFlag::O_CLOEXEC)?;
        fcntl_setfl(&rd, OFlags::NONBLOCK)?;
        let raw = match &setup {
            Setup::Writes(file) => Some(RawTrace::new(file.try_clone()?)),
            _ => None,
        };
        let source = Pipe {
            data: File::from(rd),
            cancelled,
            raw,
        };
        let result = spawn("fastgate trace", move || {
            let mut source = BufReader::new(source);
            let parsed = decode(&mut source, &cwd, scratch, setup);
            if let Some(error) = source.into_inner().raw.and_then(|raw| raw.error) {
                return Err(io::Error::other(format!(
                    "raw write trace could not be retained: {error}"
                )));
            }
            Ok(parsed)
        })?;
        Ok((
            writer,
            Self {
                result,
                _cancel: cancel,
            },
        ))
    }

    pub fn finish(self, until: Instant) -> io::Result<trace::Parsed> {
        wait(&self.result, until)?
    }
}

fn decode(
    source: &mut BufReader<Pipe>,
    cwd: &Path,
    scratch: Option<PathBuf>,
    setup: Setup,
) -> trace::Parsed {
    match setup {
        Setup::Audit => trace::decode(source, cwd, scratch, None, false, None),
        Setup::Ordinary(observing) => {
            trace::decode(source, cwd, scratch, None, false, Some(observing))
        }
        Setup::Narrow {
            root,
            scratch,
            private_scratch,
            cargo,
        } => trace::decode_narrow(
            source,
            cwd,
            root,
            scratch,
            private_scratch,
            cargo.map(|proof| *proof),
        ),
        Setup::Case {
            root,
            helper,
            program,
        } => trace::decode_case(source, cwd, root, helper, program),
        Setup::Protected { helper, payload } => {
            trace::decode(source, cwd, scratch, Some((helper, payload)), false, None)
        }
        // The reader keeps its own handle on the raw file.
        Setup::Writes(_) => trace::decode(source, cwd, scratch, None, true, None),
    }
}

struct Pipe {
    data: File,
    cancelled: OwnedFd,
    raw: Option<RawTrace>,
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut ready = [
            PollFd::new(&self.data, PollFlags::IN),
            PollFd::new(&self.cancelled, PollFlags::IN),
        ];
        loop {
            match poll(&mut ready, None) {
                Err(Errno::INTR) => continue,
                Err(why) => return Err(why.into()),
                Ok(_) if !ready[1].revents().is_empty() => {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Ok(_) => {}
            }
            match (&self.data).read(buffer) {
                Err(why)
                    if matches!(
                        why.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Ok(count) => {
                    if let Some(raw) = &mut self.raw {
                        raw.record(&buffer[..count]);
                    }
                    return Ok(count);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

struct RawTrace {
    file: File,
    remaining: usize,
    error: Option<io::Error>,
}

impl RawTrace {
    fn new(file: File) -> Self {
        Self {
            file,
            remaining: trace::TRACE_LIMIT,
            error: None,
        }
    }

    fn record(&mut self, bytes: &[u8]) {
        let count = bytes.len().min(self.remaining);
        if count != 0 && self.error.is_none() {
            self.error = self.file.write_all(&bytes[..count]).err();
            self.remaining -= count;
        }
    }
}

pub(super) fn spawn<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<Receiver<T>> {
    let (send, recv) = sync_channel(1);
    thread::Builder::new().name(name.into()).spawn(move || {
        let _ = send.send(work());
    })?;
    Ok(recv)
}

pub(super) fn wait<T>(recv: &Receiver<T>, until: Instant) -> io::Result<T> {
    recv.recv_timeout(until.saturating_duration_since(Instant::now()))
        .map_err(|error| match error {
            RecvTimeoutError::Timeout => io::ErrorKind::TimedOut.into(),
            RecvTimeoutError::Disconnected => io::Error::other("observation worker stopped"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_trace_keeps_only_the_bounded_prefix() {
        let file = File::from(
            rustix::fs::memfd_create(c"trace", rustix::fs::MemfdFlags::CLOEXEC).unwrap(),
        );
        let kept = file.try_clone().unwrap();
        let mut raw = RawTrace::new(file);
        raw.remaining = 4;
        raw.record(b"abcdef");
        raw.record(b"more");
        let mut bytes = [0; 4];
        use std::os::unix::fs::FileExt;
        assert_eq!(kept.metadata().unwrap().len(), 4);
        kept.read_exact_at(&mut bytes, 0).unwrap();
        assert_eq!(&bytes, b"abcd");
    }
}
