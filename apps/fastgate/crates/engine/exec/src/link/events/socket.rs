//! The native link's events: an abstract Unix socket per worker. The coordinator takes a peer only
//! when the kernel's credentials name the worker it started, and the worker sends only when they
//! name the coordinator its arguments gave.

use super::{Endpoint, FLUSH_WAIT};
use rustix::net::{self, AddressFamily, SocketFlags, SocketType};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::linux::net::SocketAddrExt,
    os::unix::net::{SocketAddr, UnixListener, UnixStream},
    time::Instant,
};

/// The most connections one poll accepts while it looks for the worker's.
const ACCEPT_LIMIT: usize = 4;
/// The most a sink keeps while its coordinator is slow to read; past it, events are dropped,
/// because they only draw progress.
const PENDING_LIMIT: usize = 4 << 20;
/// One read's chunk: one whole line and its newline.
const CHUNK: usize = super::LINE_LIMIT + 1;

pub(super) struct Tail {
    listener: UnixListener,
    peer: Option<UnixStream>,
}

impl Tail {
    pub(super) fn create() -> io::Result<(Tail, Endpoint)> {
        let name = format!("fastgate-event-{}", fastgate_base::RunId::generate());
        let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?)?;
        listener.set_nonblocking(true)?;
        let endpoint = Endpoint::Socket {
            name,
            coordinator: std::process::id(),
        };
        Ok((
            Tail {
                listener,
                peer: None,
            },
            endpoint,
        ))
    }

    fn accept(&self, (pid, birth): (u32, u64)) -> Option<UnixStream> {
        for _ in 0..ACCEPT_LIMIT {
            let (peer, _) = self.listener.accept().ok()?;
            if exact_peer(&peer, pid) && crate::link::same_process(pid, birth) {
                peer.set_nonblocking(true).ok()?;
                // EOF on the unused direction releases the worker once its identity is proved.
                let _ = peer.shutdown(Shutdown::Write);
                return Some(peer);
            }
        }
        None
    }

    /// Appends what the worker sent since the last poll, up to `limit` bytes. True once the worker
    /// closed the stream or a read failed.
    pub(super) fn read(&mut self, worker: (u32, u64), bytes: &mut Vec<u8>, limit: usize) -> bool {
        if self.peer.is_none() {
            self.peer = self.accept(worker);
        }
        let Some(peer) = &mut self.peer else {
            return false;
        };
        let mut chunk = [0u8; CHUNK];
        let mut taken = 0;
        loop {
            if taken >= limit {
                return false;
            }
            match peer.read(&mut chunk) {
                Ok(0) => return true,
                Ok(n) => {
                    taken += n;
                    bytes.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return false,
                Err(_) => return true,
            }
        }
    }
}

pub(super) struct Sink {
    stream: UnixStream,
    pending: Vec<u8>,
}

impl Sink {
    pub(super) fn open(name: &str, coordinator: u32) -> Option<Sink> {
        let fd = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .ok()?;
        let destination = net::SocketAddrUnix::new_abstract_name(name.as_bytes()).ok()?;
        net::connect(&fd, &destination).ok()?;
        let stream = UnixStream::from(fd);
        exact_peer(&stream, coordinator).then(|| Sink {
            stream,
            pending: Vec::new(),
        })
    }

    pub(super) fn send(&mut self, line: &[u8]) {
        if self.pending.len() + line.len() < PENDING_LIMIT {
            self.pending.extend_from_slice(line);
            self.pending.push(b'\n');
        }
        self.flush(None);
    }

    pub(super) fn deliver(&mut self, line: &[u8]) -> io::Result<()> {
        self.pending.extend_from_slice(line);
        self.pending.push(b'\n');
        self.stream.set_nonblocking(false)?;
        self.flush(Some(Instant::now() + FLUSH_WAIT));
        self.stream.set_nonblocking(true)?;
        if !self.pending.is_empty() {
            return Err(io::Error::other(
                "the worker could not report its case failure",
            ));
        }
        Ok(())
    }

    /// Writes what the socket takes now, or waits up to the finishing worker's deadline.
    fn flush(&mut self, deadline: Option<Instant>) {
        while !self.pending.is_empty() {
            if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() || self.stream.set_write_timeout(Some(remaining)).is_err() {
                    return;
                }
            }
            match self.stream.write(&self.pending) {
                Ok(0) => return,
                Ok(n) => {
                    self.pending.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(_) => return,
            }
        }
    }

    #[cfg(test)]
    pub(super) fn pending(&self) -> usize {
        self.pending.len()
    }

    #[cfg(test)]
    pub(super) fn stream(&self) -> &UnixStream {
        &self.stream
    }
}

impl Drop for Sink {
    /// Keep the process alive while the coordinator verifies the peer's birth. A successful write
    /// alone can leave all events buffered on an unaccepted socket.
    fn drop(&mut self) {
        let deadline = Instant::now() + FLUSH_WAIT;
        if self.stream.set_nonblocking(false).is_err() {
            return;
        }
        self.flush(Some(deadline));
        let _ = self.stream.shutdown(Shutdown::Write);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || self.stream.set_read_timeout(Some(remaining)).is_err() {
                return;
            }
            match self.stream.read(&mut [0]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                _ => return,
            }
        }
    }
}

fn exact_peer(peer: &UnixStream, pid: u32) -> bool {
    net::sockopt::socket_peercred(peer).is_ok_and(|cred| {
        cred.uid == rustix::process::geteuid() && cred.pid.as_raw_nonzero().get() as u32 == pid
    })
}

#[cfg(any(test, feature = "test-link"))]
pub(super) fn write_raw(name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut peer = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name.as_bytes())?)?;
    peer.write_all(bytes)?;
    // A parallel fixture can fork before this peer's descriptor is closed.
    peer.shutdown(Shutdown::Write)
}

#[cfg(test)]
pub(super) fn accept_raw(tail: &super::EventTail) -> UnixStream {
    match &tail.inner {
        super::Tail::Socket(tail) => tail.listener.accept().expect("a waiting peer").0,
        super::Tail::File(_) => panic!("a file tail has no socket"),
    }
}
