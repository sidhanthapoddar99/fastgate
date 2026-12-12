//! An anonymous pipe has no read timeout, so one thread reads it whole and the filter waits on
//! that thread's chunks with a bounded receive.

use std::io::{self, ErrorKind, PipeWriter, Read};
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

/// The end a filter reads.
pub struct Reader {
    chunks: Receiver<io::Result<Vec<u8>>>,
    held: Vec<u8>,
    at: usize,
    wait: Option<Duration>,
    ended: bool,
}

/// The end a child writes, as its stdout or stderr.
pub struct Writer(PipeWriter);

pub fn pair() -> io::Result<(Reader, Writer)> {
    let (mut read, write) = io::pipe()?;
    let (send, chunks) = mpsc::sync_channel(4);
    std::thread::Builder::new()
        .name("fastgate-pipe".into())
        .spawn(move || {
            let mut buf = vec![0_u8; 8192];
            loop {
                let chunk = match read.read(&mut buf) {
                    Ok(n) => Ok(buf[..n].to_vec()),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(Vec::new()),
                    Err(e) => Err(e),
                };
                let last = !matches!(&chunk, Ok(bytes) if !bytes.is_empty());
                // A filter that stopped reading dropped its receiver; the rest is unread.
                if send.send(chunk).is_err() || last {
                    return;
                }
            }
        })?;
    let reader = Reader {
        chunks,
        held: Vec::new(),
        at: 0,
        wait: None,
        ended: false,
    };
    Ok((reader, Writer(write)))
}

impl Reader {
    /// A read that waits longer than `wait` fails with `TimedOut`.
    pub fn set_read_timeout(&mut self, wait: Duration) -> io::Result<()> {
        self.wait = Some(wait);
        Ok(())
    }

    fn next_chunk(&mut self) -> io::Result<Vec<u8>> {
        let stopped = || io::Error::other("the pipe reader stopped");
        match self.wait {
            Some(wait) => match self.chunks.recv_timeout(wait) {
                Ok(chunk) => chunk,
                Err(RecvTimeoutError::Timeout) => Err(ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => Err(stopped()),
            },
            None => self.chunks.recv().map_err(|_| stopped())?,
        }
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at == self.held.len() {
            if self.ended {
                return Ok(0);
            }
            let chunk = self.next_chunk()?;
            if chunk.is_empty() {
                self.ended = true;
                return Ok(0);
            }
            self.held = chunk;
            self.at = 0;
        }
        let n = buf.len().min(self.held.len() - self.at);
        buf[..n].copy_from_slice(&self.held[self.at..self.at + n]);
        self.at += n;
        Ok(n)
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
        Self::from(writer.0)
    }
}

/// Windows offers no cheap identity check for two pipe handles, so each stream is filtered on
/// its own.
pub fn stdout_shares_stderr() -> io::Result<bool> {
    Ok(false)
}
