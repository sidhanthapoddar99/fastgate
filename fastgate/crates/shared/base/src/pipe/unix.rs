//! A socket pair: a socket read honours a timeout, and both ends can be shared by fd.

use std::io::{self, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::time::Duration;

/// The end a filter reads.
pub struct Reader(UnixStream);

/// The end a child writes, as its stdout or stderr.
pub struct Writer(UnixStream);

pub fn pair() -> io::Result<(Reader, Writer)> {
    let (reader, writer) = UnixStream::pair()?;
    Ok((Reader(reader), Writer(writer)))
}

impl Reader {
    /// A read that waits longer than `wait` fails with `TimedOut` or `WouldBlock`.
    pub fn set_read_timeout(&mut self, wait: Duration) -> io::Result<()> {
        self.0.set_read_timeout(Some(wait))
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Writer {
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }
}

/// This process can write the end too, as a child would.
impl io::Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::Write::write(&mut self.0, buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        io::Write::flush(&mut self.0)
    }
}

impl From<Writer> for Stdio {
    fn from(writer: Writer) -> Self {
        Self::from(OwnedFd::from(writer.0))
    }
}

/// Whether this process's stdout and stderr write into one socket or one writable pipe, so the
/// bytes of both arrive in their original order at one reader.
pub fn stdout_shares_stderr() -> io::Result<bool> {
    same_sink(io::stdout(), io::stderr())
}

fn same_sink(out: impl AsFd, err: impl AsFd) -> io::Result<bool> {
    use rustix::fs::{FileType, OFlags, fcntl_getfl, fstat};
    let stdout = fstat(&out)?;
    let stderr = fstat(&err)?;
    if (stdout.st_dev, stdout.st_ino) != (stderr.st_dev, stderr.st_ino) {
        return Ok(false);
    }
    match FileType::from_raw_mode(stdout.st_mode) {
        FileType::Socket => Ok(true),
        FileType::Fifo => {
            let writable = |flags: OFlags| flags & OFlags::ACCMODE != OFlags::RDONLY;
            Ok(writable(fcntl_getfl(&out)?) && writable(fcntl_getfl(&err)?))
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_pipe_writers_share_a_sink() {
        let (reader, writer) = io::pipe().expect("pipe");
        let other = writer.try_clone().expect("duplicate writer");
        assert!(same_sink(&writer, &other).expect("identical writers"));
        assert!(!same_sink(&writer, &reader).expect("read end"));
        assert!(!same_sink(&reader, &writer).expect("read end"));
    }

    #[test]
    fn a_read_with_nothing_written_waits_only_its_timeout() {
        let (mut reader, _writer) = pair().expect("pair");
        reader
            .set_read_timeout(Duration::from_millis(20))
            .expect("timeout");
        let error = reader.read(&mut [0; 8]).expect_err("nothing was written");
        assert!(matches!(
            error.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ));
    }
}
