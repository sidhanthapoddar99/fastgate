//! An internal one-failure channel. It carries observations only. The worker's separate report
//! and exact retirement remain the authority for anything that can affect the verdict.

use super::{Failure, Live};
use rustix::net::{self, AddressFamily, SocketFlags, SocketType};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    os::linux::net::SocketAddrExt,
    os::unix::net::{SocketAddr, UnixListener, UnixStream},
};

const FRAME_LIMIT: usize = 16 * 1024;
const ACCEPT_LIMIT: usize = 4;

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
    failure: Failure,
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
        let live = live.filter(|live| live.accepts_failures())?.clone();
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

    fn read(&mut self, pid: u32, birth: u64) -> bool {
        if self.peer.is_none() {
            self.peer = self.accept(pid, birth);
        }
        let Some(peer) = &mut self.peer else {
            return false;
        };
        let mut bytes = [0u8; FRAME_LIMIT + 1];
        match peer.read(&mut bytes[..FRAME_LIMIT + 1 - self.bytes.len()]) {
            Ok(n) => {
                self.bytes.extend_from_slice(&bytes[..n]);
                if self.bytes.len() > FRAME_LIMIT {
                    return true;
                }
                if n == 0 || self.bytes.ends_with(b"\n") {
                    self.deliver();
                    return true;
                }
                false
            }
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                false
            }
            Err(_) => true,
        }
    }

    fn deliver(&self) {
        let Ok(event) = serde_json::from_slice::<Observation>(&self.bytes) else {
            return;
        };
        if event.version == 1
            && event.run == self.run
            && self
                .part
                .as_ref()
                .is_none_or(|part| event.part.as_ref() == Some(part))
            && self.targets.contains(&event.failure.target)
            && event.failure.status == fast_gate_run::CaseStatus::Failed
        {
            self.live
                .failure(Some(&event.run), event.part.as_deref(), event.failure);
        }
    }
}

pub struct Client(UnixStream);

impl Client {
    /// The worker connects after it verifies its lease. The socket is never installed as stdio
    /// or inherited by a workload.
    pub fn open(address: &Address) -> Option<Self> {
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
        exact_peer(&stream, address.coordinator).then_some(Self(stream))
    }

    pub fn failure(mut self, run: &str, part: Option<&str>, failure: Failure) {
        let event = Observation {
            version: 1,
            run: run.into(),
            part: part.map(str::to_owned),
            failure,
        };
        if let Ok(mut bytes) = serde_json::to_vec(&event)
            && bytes.len() < FRAME_LIMIT
        {
            bytes.push(b'\n');
            let _ = self.0.write_all(&bytes);
        }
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
