//! Bind the three ordinary pipe roles independently of the tracer and control socket.

use super::control::Control;
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{self, FileType, OFlags},
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    },
};
use serde::{Deserialize, Serialize};
use std::io::{self, IoSlice, IoSliceMut};

const PIPES: u8 = b'P';

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct PipeIdentity(u64, u64);

impl PipeIdentity {
    pub(super) fn read(fd: impl AsFd, access: OFlags) -> io::Result<Self> {
        let stat = fs::fstat(&fd)?;
        let flags = fs::fcntl_getfl(fd)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Fifo
            || flags & OFlags::ACCMODE != access
            || flags.intersects(OFlags::NONBLOCK | OFlags::PATH | OFlags::APPEND)
        {
            return Err(invalid(
                "a payload descriptor is not an ordinary blocking pipe",
            ));
        }
        Ok(Self(stat.st_dev, stat.st_ino))
    }
}

pub(super) struct PayloadPipes {
    pub stdout: Option<OwnedFd>,
    stdin: OwnedFd,
    stderr: OwnedFd,
    ordinary_root: OwnedFd,
}

impl PayloadPipes {
    pub(super) fn new(
        stdout: OwnedFd,
        stderr: OwnedFd,
        ordinary_root: OwnedFd,
    ) -> io::Result<Self> {
        Ok(Self {
            stdout: Some(stdout),
            stdin: eof_pipe()?,
            stderr,
            ordinary_root,
        })
    }

    pub(super) fn proof(&self) -> io::Result<PipeProof> {
        let stdout = self
            .stdout
            .as_ref()
            .ok_or_else(|| invalid("stdout was already attached"))?;
        let proof = PipeProof {
            stdin: PipeIdentity::read(&self.stdin, OFlags::RDONLY)?,
            stdout: PipeIdentity::read(stdout, OFlags::WRONLY)?,
            stderr: PipeIdentity::read(&self.stderr, OFlags::WRONLY)?,
        };
        proof.distinct()?;
        Ok(proof)
    }

    pub(super) fn send(self, control: &Control<'_>) -> io::Result<()> {
        if self.stdout.is_some() {
            return Err(invalid("the exact payload stdout was not attached"));
        }
        let fds = [
            self.stdin.as_fd(),
            self.stderr.as_fd(),
            self.ordinary_root.as_fd(),
        ];
        let mut storage = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
        let mut message = SendAncillaryBuffer::new(&mut storage);
        control.before_write()?;
        if !message.push(SendAncillaryMessage::ScmRights(&fds))
            || control.finish(
                sendmsg(
                    control.stream,
                    &[IoSlice::new(&[PIPES])],
                    &mut message,
                    SendFlags::NOSIGNAL,
                )
                .map_err(Into::into),
            )? != 1
        {
            return Err(invalid("the control socket did not send the payload pipes"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(super) struct PipeProof {
    stdin: PipeIdentity,
    stdout: PipeIdentity,
    stderr: PipeIdentity,
}

impl PipeProof {
    fn distinct(self) -> io::Result<()> {
        if self.stdin == self.stdout || self.stdin == self.stderr || self.stdout == self.stderr {
            return Err(invalid("the payload pipes alias one another"));
        }
        Ok(())
    }

    pub(super) fn receive(self, control: &Control<'_>) -> io::Result<(OwnedFd, OwnedFd)> {
        self.distinct()?;
        let [stdin, stderr, ordinary_root] = receive(control)?;
        if self.stdin != PipeIdentity::read(&stdin, OFlags::RDONLY)?
            || self.stderr != PipeIdentity::read(&stderr, OFlags::WRONLY)?
            || self.stdout != PipeIdentity::read(std::io::stdout(), OFlags::WRONLY)?
        {
            return Err(invalid("the received payload pipes changed"));
        }
        nix::unistd::dup2_stderr(&stderr)?;
        Ok((stdin, ordinary_root))
    }

    pub(super) fn verify(self) -> io::Result<()> {
        if self.stdin != PipeIdentity::read(std::io::stdin(), OFlags::RDONLY)?
            || self.stdout != PipeIdentity::read(std::io::stdout(), OFlags::WRONLY)?
            || self.stderr != PipeIdentity::read(std::io::stderr(), OFlags::WRONLY)?
        {
            return Err(invalid("a standard payload pipe changed before exec"));
        }
        Ok(())
    }
}

fn receive(control: &Control<'_>) -> io::Result<[OwnedFd; 3]> {
    let mut storage = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
    let mut message = RecvAncillaryBuffer::new(&mut storage);
    let mut label = [0];
    control.before_read()?;
    let result = control.finish(
        recvmsg(
            control.stream,
            &mut [IoSliceMut::new(&mut label)],
            &mut message,
            RecvFlags::CMSG_CLOEXEC,
        )
        .map_err(Into::into),
    )?;
    let fds: Vec<_> = message
        .drain()
        .flat_map(|item| match item {
            RecvAncillaryMessage::ScmRights(fds) => fds.collect(),
            _ => Vec::new(),
        })
        .collect();
    if result.bytes != 1
        || label != [PIPES]
        || result
            .flags
            .intersects(ReturnFlags::CTRUNC | ReturnFlags::TRUNC)
    {
        return Err(invalid(
            "the protected helper did not receive the exact pipe packet",
        ));
    }
    fds.try_into().map_err(|_| {
        invalid("the protected helper expected two pipes and the pinned ordinary filesystem root")
    })
}

/// Read end of a distinct pipe whose only writer has already closed.
pub(super) fn eof_pipe() -> io::Result<OwnedFd> {
    let (reader, writer) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC)?;
    drop(writer);
    Ok(reader)
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn sealed_stdin_is_an_empty_read_pipe_independent_of_both_outputs() {
        let (_, stdout) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).unwrap();
        let (_, stderr) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).unwrap();
        let mut pipes =
            PayloadPipes::new(stdout, stderr, std::fs::File::open(".").unwrap().into()).unwrap();
        assert!(pipes.proof().is_ok());
        let mut input = std::fs::File::from(pipes.stdin);
        assert_eq!(input.read(&mut [0]).unwrap(), 0);
        let stdout = pipes.stdout.take().unwrap();
        let alias = rustix::io::fcntl_dupfd_cloexec(&stdout, 3).unwrap();
        assert!(
            PayloadPipes::new(stdout, alias, std::fs::File::open(".").unwrap().into())
                .unwrap()
                .proof()
                .is_err()
        );
    }
}
