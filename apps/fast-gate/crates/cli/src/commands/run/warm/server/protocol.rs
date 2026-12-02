//! Commands and bounded receipts on the scope socket.

use super::{Checked, HANDSHAKE, POLL};
use crate::commands::run::warm::credit::{self, Action, Credit, KEY_BYTES, Proof};
use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = (1 << 20) - 1;

pub(super) enum Request {
    Shadow,
    Compare(String),
    Use(String),
}

impl Request {
    pub(super) fn read(input: &mut impl Read) -> io::Result<Self> {
        let kind = credit::byte(input)?;
        if kind == 0 {
            return Ok(Self::Shadow);
        }
        let mut key = [0; KEY_BYTES];
        input.read_exact(&mut key)?;
        if !key.iter().all(u8::is_ascii_hexdigit) {
            return Err(invalid());
        }
        let key = String::from_utf8(key.into()).map_err(io::Error::other)?;
        match kind {
            1 => Ok(Self::Compare(key)),
            2 => Ok(Self::Use(key)),
            _ => Err(invalid()),
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Shadow => "",
            Self::Compare(key) | Self::Use(key) => key,
        }
    }
}

pub(super) fn offer(
    mut stream: &UnixStream,
    generation: &str,
    credit: &mut Credit,
    request: &Request,
) -> io::Result<bool> {
    stream.set_write_timeout(Some(HANDSHAKE))?;
    let key = request.key();
    credit.select(key);
    let proof = match request {
        Request::Use(_) => match credit.qualified(key) {
            Some(proof) => Some(proof),
            None => {
                stream.write_all(&[0])?;
                return Ok(false);
            }
        },
        _ => None,
    };
    stream.write_all(&[1, credit.count(key)])?;
    credit::write_blob(&mut stream, generation.as_bytes())?;
    if let Some(proof) = proof {
        credit::write_blob(&mut stream, &proof.bytes)?;
    }
    Ok(true)
}

pub(super) fn settle(
    mut stream: UnixStream,
    credit: &mut Credit,
    request: Request,
    checked: Checked,
) -> io::Result<bool> {
    stream.set_write_timeout(Some(HANDSHAKE))?;
    stream.write_all(&checked.exit.to_le_bytes())?;
    stream.write_all(&checked.wall_ms.to_le_bytes())?;
    credit::write_blob(&mut stream, &checked.output)?;
    stream.set_read_timeout(Some(HANDSHAKE))?;
    if checked.exit != 0 {
        credit.clear();
    }
    match (credit::byte(&mut stream)?, request) {
        (0, _) => Ok(false),
        (1, _) => Ok(true),
        (2, Request::Compare(key)) if checked.exit == 0 => {
            let identity = credit::read_blob(&mut stream, KEY_BYTES)?;
            let identity = String::from_utf8(identity).map_err(io::Error::other)?;
            let bytes = credit::read_blob(&mut stream, credit::PROOF_LIMIT)?;
            stream.write_all(&[credit.agree(key, Proof { identity, bytes })])?;
            Ok(true)
        }
        _ => Err(invalid()),
    }
}

pub(in super::super) struct Offer {
    pub(in super::super) generation: String,
    pub(in super::super) count: u8,
    pub(in super::super) proof: Vec<u8>,
}

pub(in super::super) struct Client {
    stream: UnixStream,
    pub(in super::super) pid: u32,
    pub(in super::super) offer: Option<Offer>,
}

impl Client {
    pub(in super::super) fn connect(
        key: &str,
        identity: &str,
        timeout: Duration,
        action: Action<'_>,
    ) -> io::Result<Self> {
        let mut stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(key)?)?;
        let peer = rustix::net::sockopt::socket_peercred(&stream)?;
        let pid = peer.pid.as_raw_nonzero().get() as u32;
        if peer.uid != rustix::process::geteuid() || !same_binary(pid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unverified warm peer",
            ));
        }
        stream.set_write_timeout(Some(HANDSHAKE))?;
        stream.set_read_timeout(Some(HANDSHAKE))?;
        stream.write_all(identity.as_bytes())?;
        send(&mut stream, action)?;
        let offer = read_offer(&mut stream, action)?;
        stream.set_read_timeout(Some(timeout.saturating_add(HANDSHAKE)))?;
        Ok(Self { stream, pid, offer })
    }

    pub(in super::super) fn await_ready(
        key: &str,
        identity: &str,
        timeout: Duration,
        action: Action<'_>,
    ) -> io::Result<Self> {
        let cutoff = Instant::now() + HANDSHAKE;
        loop {
            match Self::connect(key, identity, timeout, action) {
                Err(error)
                    if error.kind() == io::ErrorKind::ConnectionRefused
                        && Instant::now() < cutoff =>
                {
                    std::thread::sleep(POLL);
                }
                result => return result,
            }
        }
    }

    pub(in super::super) fn result(&mut self) -> io::Result<Checked> {
        let mut exit = [0; 4];
        let mut wall = [0; 8];
        self.stream.read_exact(&mut exit)?;
        self.stream.read_exact(&mut wall)?;
        Ok(Checked {
            exit: i32::from_le_bytes(exit),
            wall_ms: u64::from_le_bytes(wall),
            output: credit::read_blob(&mut self.stream, OUTPUT_LIMIT)?,
        })
    }

    pub(in super::super) fn finish(mut self, keep: bool) -> io::Result<()> {
        self.stream.write_all(&[u8::from(keep)])
    }

    pub(in super::super) fn agree(mut self, proof: &Proof) -> io::Result<u8> {
        self.stream.write_all(&[2])?;
        credit::write_blob(&mut self.stream, proof.identity.as_bytes())?;
        credit::write_blob(&mut self.stream, &proof.bytes)?;
        match credit::byte(&mut self.stream)? {
            count @ 1..=credit::REQUIRED => Ok(count),
            _ => Err(invalid()),
        }
    }
}

fn send(stream: &mut UnixStream, action: Action<'_>) -> io::Result<()> {
    let (kind, key) = match action {
        Action::Shadow => (0, ""),
        Action::Compare(key) => (1, key),
        Action::Use(key) => (2, key),
    };
    stream.write_all(&[kind])?;
    stream.write_all(key.as_bytes())
}

fn read_offer(stream: &mut UnixStream, action: Action<'_>) -> io::Result<Option<Offer>> {
    match credit::byte(stream)? {
        0 if matches!(action, Action::Use(_)) => return Ok(None),
        1 => {}
        _ => return Err(invalid()),
    }
    let count = credit::byte(stream)?;
    let generation =
        String::from_utf8(credit::read_blob(stream, 128)?).map_err(io::Error::other)?;
    let proof = if matches!(action, Action::Use(_)) {
        if count != credit::REQUIRED {
            return Err(invalid());
        }
        credit::read_blob(stream, credit::PROOF_LIMIT)?
    } else {
        Vec::new()
    };
    Ok(Some(Offer {
        generation,
        count,
        proof,
    }))
}

pub(super) fn same_binary(pid: u32) -> bool {
    let own = std::fs::metadata("/proc/self/exe");
    let peer = std::fs::metadata(format!("/proc/{pid}/exe"));
    matches!((own, peer), (Ok(own), Ok(peer)) if (own.dev(), own.ino()) == (peer.dev(), peer.ino()))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid warm tool receipt")
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEFORE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const AFTER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn the_protocol_refuses_warm_execution_before_three_matching_comparisons() {
        let mut credit = Credit::default();
        assert_eq!(credited(&mut credit, BEFORE), None);
        for count in 1..=credit::REQUIRED {
            assert_eq!(compare(&mut credit, BEFORE), count);
        }
        assert_eq!(
            credited(&mut credit, BEFORE).as_deref(),
            Some(b"native inputs".as_slice())
        );
        assert_eq!(credited(&mut credit, AFTER), None);
        assert_eq!(credited(&mut credit, BEFORE), None);
        assert_eq!(credited(&mut Credit::default(), AFTER), None);
    }

    fn credited(credit: &mut Credit, key: &str) -> Option<Vec<u8>> {
        let (mut client, server) = UnixStream::pair().unwrap();
        let offered = offer(&server, "scope", credit, &Request::Use(key.into())).unwrap();
        let offer = read_offer(&mut client, Action::Use(key)).unwrap();
        assert_eq!(offered, offer.is_some());
        offer.map(|offer| offer.proof)
    }

    fn compare(credit: &mut Credit, key: &str) -> u8 {
        let (mut socket, server) = UnixStream::pair().unwrap();
        let request = Request::Compare(key.into());
        assert!(offer(&server, "scope", credit, &request).unwrap());
        let offer = read_offer(&mut socket, Action::Compare(key)).unwrap();
        std::thread::scope(|threads| {
            let server = threads.spawn(|| {
                let checked = Checked {
                    exit: 0,
                    wall_ms: 1,
                    output: vec![],
                };
                assert!(settle(server, credit, request, checked).unwrap());
            });
            let mut client = Client {
                stream: socket,
                pid: 0,
                offer,
            };
            assert_eq!(client.result().unwrap().exit, 0);
            let count = client
                .agree(&Proof {
                    identity: key.into(),
                    bytes: b"native inputs".to_vec(),
                })
                .unwrap();
            server.join().unwrap();
            count
        })
    }
}
