//! An internal channel from a queue worker to the foreground that draws its run: each target's
//! start and end and each case's result, one JSON line apiece. It carries observations only. The
//! worker's separate report and exact retirement remain the authority for anything that can
//! affect the verdict.

use super::{Live, seen::Seen};
use rustix::net::{self, AddressFamily, SocketFlags, SocketType};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    os::linux::net::SocketAddrExt,
    os::unix::net::{SocketAddr, UnixListener, UnixStream},
    time::Duration,
};

/// The longest line one observation may take.
const FRAME_LIMIT: usize = 16 * 1024;
const ACCEPT_LIMIT: usize = 4;
/// The most a worker keeps while the foreground is slow to read; past it, observations are
/// dropped, because they only draw progress.
const PENDING_LIMIT: usize = 4 << 20;
/// The most the foreground reads at one poll, so one busy worker cannot hold its wait loop.
const READ_LIMIT: usize = 1 << 20;
/// How long a finishing worker waits for the foreground to take what it still holds.
const FLUSH_WAIT: Duration = Duration::from_secs(2);
const VERSION: u32 = 2;

#[derive(Debug, Serialize, Deserialize)]
pub struct Address {
    name: String,
    coordinator: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    version: u32,
    run: String,
    part: Option<String>,
    seen: Seen,
}

pub struct Channel {
    address: Address,
    listener: UnixListener,
    peer: Option<UnixStream>,
    bytes: Vec<u8>,
    live: Live,
    run: String,
    targets: Vec<String>,
    part: Option<String>,
}

impl Channel {
    pub fn new(
        live: Option<&Live>,
        run: &str,
        targets: Vec<String>,
        part: Option<String>,
    ) -> Option<Self> {
        let live = live.filter(|live| live.observes())?.clone();
        let address = Address {
            name: format!("fast-gate-event-{}", fast_gate_queue::RunId::generate()),
            coordinator: std::process::id(),
        };
        let listener = UnixListener::bind_addr(&address.socket().ok()?).ok()?;
        listener.set_nonblocking(true).ok()?;
        Some(Self {
            address,
            listener,
            peer: None,
            bytes: Vec::new(),
            live,
            run: run.into(),
            targets,
            part,
        })
    }

    pub fn address(&self) -> &Address {
        &self.address
    }

    pub fn observe(mut self, started: &mut fast_gate_queue::Started) {
        started.observe_command(move |pid, birth| self.read(pid, birth));
    }

    fn accept(&self, pid: u32, birth: u64) -> Option<UnixStream> {
        for _ in 0..ACCEPT_LIMIT {
            let (peer, _) = self.listener.accept().ok()?;
            if exact_peer(&peer, pid) && fast_gate_queue::machine::procs::same_process(pid, birth) {
                peer.set_nonblocking(true).ok()?;
                return Some(peer);
            }
        }
        None
    }

    /// Reads what the worker sent since the last poll and delivers each whole line. True once
    /// the channel is done: the worker closed it, or sent something it may not.
    fn read(&mut self, pid: u32, birth: u64) -> bool {
        if self.peer.is_none() {
            self.peer = self.accept(pid, birth);
        }
        let Some(peer) = &mut self.peer else {
            return false;
        };
        let mut chunk = [0u8; FRAME_LIMIT + 1];
        let mut taken = 0;
        let done = loop {
            if taken >= READ_LIMIT {
                break false;
            }
            match peer.read(&mut chunk) {
                Ok(0) => break true,
                Ok(n) => {
                    taken += n;
                    self.bytes.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break false,
                Err(_) => break true,
            }
        };
        !self.deliver() || done
    }

    /// Delivers every whole line held; false when a line is too long or not an observation this
    /// channel may carry, which ends the channel.
    fn deliver(&mut self) -> bool {
        while let Some(end) = self.bytes.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.bytes.drain(..=end).collect();
            if line.len() > FRAME_LIMIT + 1 || !self.accept_line(&line[..end]) {
                return false;
            }
        }
        self.bytes.len() <= FRAME_LIMIT
    }

    /// Whether this channel's job may report `seen`: every observation names one of its targets,
    /// and a job for one part reports only that part, because a worker that names another target
    /// or part would move the foreground's view of work it does not run.
    fn owns(&self, seen: &Seen) -> bool {
        let owned = |target: &str| self.targets.iter().any(|t| t == target);
        let in_part = |part: Option<&String>| self.part.is_none() || part == self.part.as_ref();
        match seen {
            Seen::Case(case) => {
                owned(&case.target)
                    && in_part(case.part.as_ref())
                    && case.failure.as_ref().is_none_or(|f| {
                        f.target == case.target && f.status == fast_gate_run::CaseStatus::Failed
                    })
            }
            Seen::Start { target, part } | Seen::Around { target, part } => {
                owned(target) && in_part(part.as_ref())
            }
            Seen::End { target, .. } => owned(target),
        }
    }

    fn accept_line(&self, line: &[u8]) -> bool {
        let Ok(event) = serde_json::from_slice::<Observation>(line) else {
            return false;
        };
        let fits = event.version == VERSION
            && event.run == self.run
            && event.part == self.part
            && self.owns(&event.seen);
        if fits {
            self.live.observe(Some(&event.run), event.seen);
        }
        fits
    }
}

/// The worker's end. It never blocks the run: what the foreground has not taken yet waits in a
/// bounded buffer.
pub struct Client {
    stream: UnixStream,
    run: String,
    part: Option<String>,
    pending: Vec<u8>,
}

impl Client {
    /// The worker connects after it verifies its lease. The socket is never installed as stdio
    /// or inherited by a workload.
    pub fn open(address: &Address, run: &str, part: Option<&str>) -> Option<Self> {
        let fd = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .ok()?;
        let destination = net::SocketAddrUnix::new_abstract_name(address.name.as_bytes()).ok()?;
        net::connect(&fd, &destination).ok()?;
        let stream = UnixStream::from(fd);
        exact_peer(&stream, address.coordinator).then(|| Self {
            stream,
            run: run.into(),
            part: part.map(str::to_owned),
            pending: Vec::new(),
        })
    }

    pub fn send(&mut self, seen: Seen) {
        let event = Observation {
            version: VERSION,
            run: self.run.clone(),
            part: self.part.clone(),
            seen,
        };
        if let Ok(mut bytes) = serde_json::to_vec(&event)
            && bytes.len() < FRAME_LIMIT
            && self.pending.len() + bytes.len() < PENDING_LIMIT
        {
            bytes.push(b'\n');
            self.pending.extend_from_slice(&bytes);
        }
        self.flush();
    }

    /// Writes what the socket takes now.
    fn flush(&mut self) {
        while !self.pending.is_empty() {
            match self.stream.write(&self.pending) {
                Ok(0) => return self.pending.clear(),
                Ok(n) => {
                    self.pending.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(_) => return self.pending.clear(),
            }
        }
    }
}

impl Drop for Client {
    /// The last lines get a short wait, so the foreground sees how each target ended.
    fn drop(&mut self) {
        if self.pending.is_empty()
            || self.stream.set_nonblocking(false).is_err()
            || self.stream.set_write_timeout(Some(FLUSH_WAIT)).is_err()
        {
            return;
        }
        let _ = self.stream.write_all(&self.pending);
    }
}

impl Address {
    fn socket(&self) -> io::Result<SocketAddr> {
        SocketAddr::from_abstract_name(self.name.as_bytes())
    }
}

fn exact_peer(peer: &UnixStream, pid: u32) -> bool {
    net::sockopt::socket_peercred(peer).is_ok_and(|cred| {
        cred.uid == rustix::process::geteuid() && cred.pid.as_raw_nonzero().get() as u32 == pid
    })
}

#[cfg(test)]
mod tests;
