//! Nonblocking, same-user hit notices. No filesystem socket needs creating or unlinking.

use rustix::fd::OwnedFd;
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendFlags,
    SocketAddrUnix, SocketFlags, SocketType, bind, recvmsg, sendto, socket_with, sockopt,
};
use rustix::process::geteuid;
use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) enum Read {
    Empty,
    Ignored,
    Bytes(usize),
}

pub(super) fn listen(home: &Path) -> io::Result<OwnedFd> {
    let fd = socket()?;
    sockopt::set_socket_passcred(&fd, true)?;
    bind(&fd, &address(home)?)?;
    Ok(fd)
}

pub(super) fn send(home: &Path, data: &[u8]) -> io::Result<()> {
    let address = address(home)?;
    let _ = sendto(socket()?, data, SendFlags::DONTWAIT, &address)?;
    Ok(())
}

pub(super) fn receive(fd: &OwnedFd, data: &mut [u8]) -> io::Result<Read> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmCredentials(1))];
    let mut credentials = RecvAncillaryBuffer::new(&mut space);
    let flags = RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC | RecvFlags::TRUNC;
    let received = match recvmsg(fd, &mut [IoSliceMut::new(data)], &mut credentials, flags) {
        Ok(received) => received,
        Err(rustix::io::Errno::AGAIN) => return Ok(Read::Empty),
        Err(rustix::io::Errno::INTR) => return Ok(Read::Ignored),
        Err(error) => return Err(error.into()),
    };
    if received
        .flags
        .intersects(ReturnFlags::CTRUNC | ReturnFlags::TRUNC)
        || received.bytes > data.len()
    {
        return Ok(Read::Ignored);
    }
    let own = credentials.drain().any(
        |message| matches!(message, RecvAncillaryMessage::ScmCredentials(c) if c.uid == geteuid()),
    );
    Ok(if own {
        Read::Bytes(received.bytes)
    } else {
        Read::Ignored
    })
}

fn socket() -> io::Result<OwnedFd> {
    Ok(socket_with(
        AddressFamily::UNIX,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?)
}

fn address(home: &Path) -> io::Result<SocketAddrUnix> {
    let meta = std::fs::metadata(home)?;
    let name = format!(
        "fastgate-pregate-hits-v1-{}-{:x}-{:x}",
        geteuid().as_raw(),
        meta.dev(),
        meta.ino()
    );
    Ok(SocketAddrUnix::new_abstract_name(name.as_bytes())?)
}
