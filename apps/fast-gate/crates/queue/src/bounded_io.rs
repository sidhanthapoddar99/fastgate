//! Small local files only. Refuse special files, cap the bytes read, and check a monotonic
//! deadline before each nonblocking read. A blocked kernel syscall is outside the read loop.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(2);
const TEXT_LIMIT: usize = 1 << 20;

pub(crate) fn text(path: &Path) -> io::Result<String> {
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
    String::from_utf8(bytes(&file, TEXT_LIMIT, READ_TIMEOUT)?)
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
        let interrupted =
            std::iter::repeat_with(|| Err::<u8, _>(io::Error::from(io::ErrorKind::Interrupted)));
        struct Interrupted<I>(I);
        impl<I: Iterator<Item = io::Result<u8>>> Read for Interrupted<I> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                self.0.next().expect("keeps interrupting").map(usize::from)
            }
        }
        let e = bytes(Interrupted(interrupted), 256, Duration::from_millis(10))
            .expect_err("interruptions did not block the caller");
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }
}
