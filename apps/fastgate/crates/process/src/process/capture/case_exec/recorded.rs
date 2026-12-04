//! The detached tracer must never own the case's output pipe writers.

use super::{ReleaseError, remaining};
use nix::{fcntl::OFlag, unistd::pipe2};
use rustix::{
    fd::{AsFd, AsRawFd, OwnedFd},
    fs::{self, Dir, FileType, OFlags},
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    },
};
use std::fs::File;
use std::io::{self, IoSlice, IoSliceMut, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, ChildStderr, ChildStdout};
use std::time::Instant;

pub(super) struct Pipes {
    stdout: (OwnedFd, OwnedFd),
    stderr: (OwnedFd, OwnedFd),
}

impl Pipes {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self {
            stdout: pipe2(OFlag::O_CLOEXEC)?,
            stderr: pipe2(OFlag::O_CLOEXEC)?,
        })
    }

    pub(super) fn release(
        self,
        gate: &UnixStream,
        child: &mut Child,
        deadline: Instant,
    ) -> Result<(), ReleaseError> {
        let fds = [self.stdout.1.as_fd(), self.stderr.1.as_fd()];
        loop {
            let mut storage = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
            let mut control = SendAncillaryBuffer::new(&mut storage);
            let time = remaining(deadline).map_err(ReleaseError::Untouched)?;
            gate.set_write_timeout(Some(time))
                .map_err(ReleaseError::Untouched)?;
            if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
                return Err(ReleaseError::Untouched(io::ErrorKind::InvalidData.into()));
            }
            match sendmsg(
                gate,
                &[IoSlice::new(b"g")],
                &mut control,
                SendFlags::NOSIGNAL,
            ) {
                Ok(1) => break,
                Ok(_) => {
                    return Err(ReleaseError::MaybeStarted(
                        io::ErrorKind::InvalidData.into(),
                    ));
                }
                Err(rustix::io::Errno::INTR) => continue,
                Err(why) => return Err(ReleaseError::Untouched(why.into())),
            }
        }
        child.stdout = Some(ChildStdout::from(self.stdout.0));
        child.stderr = Some(ChildStderr::from(self.stderr.0));
        Ok(())
    }
}

pub(super) fn wait_for_helper(
    gate: &mut UnixStream,
    child: u32,
    deadline: Instant,
) -> io::Result<()> {
    let mut id = [0; 4];
    let mut pending = id.as_mut_slice();
    while !pending.is_empty() {
        gate.set_read_timeout(Some(remaining(deadline)?))?;
        match gate.read(pending) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => pending = &mut pending[count..],
            Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
            Err(why) => return Err(why),
        }
    }
    if u32::from_ne_bytes(id) != child {
        return Err(io::Error::other(
            "the recorder did not exec the case helper in place",
        ));
    }
    Ok(())
}

pub(super) fn placed_outputs(gate: &mut UnixStream) -> io::Result<(OwnedFd, OwnedFd)> {
    verify_closed(Some(gate.as_raw_fd()))?;
    // The tracer has detached by the time the helper reaches this gate. Placing the
    // helper's PID afterwards leaves the tracer outside the case's own cgroup.
    gate.write_all(&std::process::id().to_ne_bytes())?;
    let (stdout, stderr) = receive(gate)?;
    if pipe_identity(&stdout)? == pipe_identity(&stderr)? {
        return Err(io::Error::other("the case output pipes alias"));
    }
    Ok((stdout, stderr))
}

pub(super) fn verify_closed(gate: Option<i32>) -> io::Result<()> {
    let entries = Dir::new(File::open("/proc/self/fd")?)?;
    let scanning = entries.fd()?.as_raw_fd();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if matches!(name, b"." | b".." | b"0" | b"1" | b"2") {
            continue;
        }
        let fd = std::str::from_utf8(name)
            .ok()
            .and_then(|name| name.parse::<i32>().ok());
        if !fd.is_some_and(|fd| Some(fd) == gate || fd == scanning) {
            return Err(io::Error::other(
                "the recorded case inherited an open descriptor",
            ));
        }
    }
    Ok(())
}

fn receive(gate: &UnixStream) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut storage = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut control = RecvAncillaryBuffer::new(&mut storage);
    let mut go = [0];
    let result = recvmsg(
        gate,
        &mut [IoSliceMut::new(&mut go)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    let fds: Vec<_> = control
        .drain()
        .flat_map(|packet| match packet {
            RecvAncillaryMessage::ScmRights(fds) => fds.collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    if result.bytes != 1
        || go != *b"g"
        || result
            .flags
            .intersects(ReturnFlags::CTRUNC | ReturnFlags::TRUNC)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let [stdout, stderr] = <[OwnedFd; 2]>::try_from(fds).map_err(|_| io::ErrorKind::InvalidData)?;
    Ok((stdout, stderr))
}

fn pipe_identity(fd: &OwnedFd) -> io::Result<(u64, u64)> {
    let stat = fs::fstat(fd)?;
    let flags = fs::fcntl_getfl(fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Fifo
        || flags & OFlags::ACCMODE != OFlags::WRONLY
        || !rustix::io::fcntl_getfd(fd)?.contains(rustix::io::FdFlags::CLOEXEC)
    {
        return Err(io::Error::other("the case received an invalid output pipe"));
    }
    Ok((stat.st_dev, stat.st_ino))
}
