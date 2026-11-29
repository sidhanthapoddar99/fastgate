//! A little gate process waits for the final admission decision. Its close-on-exec socket
//! tells the launcher when executable lookup and exec have finished.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

pub(super) const PAYLOAD: &str = "--fastgate-payload";
pub(crate) const SPAWN_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(5);

pub(super) struct Handoff {
    listener: UnixListener,
    name: String,
}

impl Handoff {
    pub(super) fn prepare(receipt: &std::path::Path) -> io::Result<Self> {
        let (_, name) = super::ack_name(receipt)
            .split_once('+')
            .ok_or_else(|| io::Error::other("the receipt has no launch nonce"))?;
        let name = format!("fastgate-exec-{}-{name}", std::process::id());
        let listener = UnixListener::bind_addr(&address(OsStr::new(&name))?)?;
        listener.set_nonblocking(true)?;
        Ok(Self { listener, name })
    }

    pub(super) fn command(&self, launcher: &[OsString], argv: &[OsString]) -> Command {
        let mut cmd = Command::new(&launcher[0]);
        cmd.args(&launcher[1..])
            .arg(PAYLOAD)
            .arg(&self.name)
            .args(argv);
        cmd
    }

    pub(super) fn peer(self, expected: u32, deadline: Option<Instant>) -> io::Result<Pending> {
        let limit = Instant::now() + SPAWN_TIMEOUT;
        let deadline = deadline.map_or(limit, |end| end.min(limit));
        let stream = loop {
            match self.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(POLL);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(timeout()),
                Err(e) => return Err(e),
            }
        };
        let peer = rustix::net::sockopt::socket_peercred(&stream)?;
        if peer.pid.as_raw_nonzero().get() as u32 != expected
            || peer.uid != rustix::process::geteuid()
        {
            return Err(io::Error::other("unexpected peer on the launch handoff"));
        }
        stream.set_read_timeout(Some(SPAWN_TIMEOUT))?;
        stream.set_write_timeout(Some(SPAWN_TIMEOUT))?;
        Ok(Pending(stream))
    }
}

/// The verified gate is still waiting for a byte. Dropping it revokes the start.
pub(super) struct Pending(UnixStream);

impl Pending {
    pub(super) fn authorize(mut self) -> io::Result<ExecProof> {
        self.0.write_all(b"y")?;
        Ok(ExecProof(self.0))
    }
}

pub(super) struct ExecProof(UnixStream);

impl ExecProof {
    pub(super) fn confirm(mut self) -> io::Result<bool> {
        let mut state = [0];
        match self.0.read(&mut state) {
            Ok(0) => Ok(true),
            Ok(_) if state == *b"f" => Ok(false),
            Ok(_) => Err(io::Error::other("invalid exec receipt")),
            Err(e) => Err(e),
        }
    }
}

pub(super) fn run(args: &[OsString]) -> i32 {
    let [name, executable, argv @ ..] = args else {
        return 3;
    };
    let mut proof = match address(name).and_then(|addr| UnixStream::connect_addr(&addr)) {
        Ok(proof) => proof,
        Err(_) => return 3,
    };
    let mut grant = [0];
    if proof.read_exact(&mut grant).is_err() || grant != *b"y" {
        return 3;
    }
    let _ = Command::new(executable).args(argv).exec();
    let _ = proof.write_all(b"f");
    3
}

fn address(name: &OsStr) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(name.as_encoded_bytes())
}

pub(crate) fn spawn(mut cmd: Command, wait: Duration) -> io::Result<Child> {
    let (send, recv) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new()
        .name("fast-gate-spawn".into())
        .spawn(move || {
            if let Err(std::sync::mpsc::SendError(Ok(child))) = send.send(cmd.spawn()) {
                stop(child);
            }
        })?;
    recv.recv_timeout(wait).map_err(|_| timeout())?
}

pub(super) fn stop(mut child: Child) {
    let _ = child.kill();
    let _ = std::thread::Builder::new().spawn(move || child.wait());
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "launch handoff deadline elapsed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revoked_pending_handoff_cannot_execute_late() {
        let d = tempfile::tempdir().expect("temp");
        let ready = d.path().join("ran");
        let gate = Handoff::prepare(&d.path().join("test+revoked.ack")).expect("handoff");
        let name = gate.name.clone().into();
        drop(gate);
        assert_eq!(
            run(&[name, "touch".into(), ready.clone().into_os_string()]),
            3
        );
        assert!(!ready.exists());
    }
}

#[cfg(test)]
mod proof_tests {
    use super::*;

    #[test]
    fn placement_alone_does_not_confirm_exec() {
        let (reader, _parked) = UnixStream::pair().expect("pair");
        reader
            .set_read_timeout(Some(Duration::from_millis(20)))
            .expect("deadline");
        assert!(
            ExecProof(reader).confirm().is_err(),
            "the exec descriptor remains open"
        );
    }

    #[test]
    fn an_explicit_exec_failure_and_exec_eof_are_distinct() {
        let (reader, mut writer) = UnixStream::pair().expect("pair");
        writer.write_all(b"f").expect("exec failed");
        assert!(!ExecProof(reader).confirm().expect("valid phase"));
        let (reader, writer) = UnixStream::pair().expect("pair");
        drop(writer);
        assert!(ExecProof(reader).confirm().expect("closed on exec"));
    }
}
