//! Linux sends the mounted FUSE session descriptor over the private helper socket. Invoke the
//! trusted system helper with a scrubbed environment, independently of the invoking shell.

use fast_gate_process::process::reaper;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, FileType};
use rustix::io::Errno;
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, recvmsg};
use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const HELPER: &str = "/usr/bin/fusermount3";
const DEADLINE: Duration = Duration::from_secs(2);

pub(super) fn mount(path: &Path, label: &str) -> io::Result<OwnedFd> {
    mount_with_options(path, label, "")
}

#[cfg(feature = "test-machine")]
pub(super) fn mount_noexec(path: &Path, label: &str) -> io::Result<OwnedFd> {
    mount_with_options(path, label, ",noexec")
}

fn mount_with_options(path: &Path, label: &str, extra: &str) -> io::Result<OwnedFd> {
    check_parent(path)?;
    let (receive, send) = UnixStream::pair()?;
    receive.set_read_timeout(Some(DEADLINE))?;
    let mut child = reaper::spawn(
        command()?
            .stdin(Stdio::from(OwnedFd::from(send)))
            .env("_FUSE_COMMFD", "0")
            .arg("-o")
            .arg(format!(
                "ro,nodev,nosuid,noatime,default_permissions,fsname={label}{extra}"
            ))
            .arg("--")
            .arg(path),
    )?;
    let result = receive_device(&receive);
    wait_for_helper(&mut child)?;
    result
}

pub(super) fn unmount(path: &Path) -> io::Result<()> {
    check_parent(path)?;
    let mut child = reaper::spawn(command()?.args(["-u", "--"]).arg(path))?;
    wait_for_helper(&mut child)
}

fn check_parent(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or(Errno::INVAL)?;
    fast_gate_process::sandbox::ViewRoot::verify_parent(parent)
}

fn command() -> io::Result<Command> {
    let metadata = std::fs::symlink_metadata(HELPER)?;
    if !metadata.is_file() || metadata.uid() != 0 || metadata.permissions().mode() & 0o022 != 0 {
        return Err(Errno::ACCESS.into());
    }
    let mut command = Command::new(HELPER);
    command
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

fn receive_device(socket: &UnixStream) -> io::Result<OwnedFd> {
    let mut byte = [0];
    let mut slices = [IoSliceMut::new(&mut byte)];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let message = recvmsg(socket, &mut slices, &mut ancillary, RecvFlags::CMSG_CLOEXEC)?;
    if message.bytes != 1 || message.flags.contains(ReturnFlags::CTRUNC) {
        return Err(Errno::BADMSG.into());
    }
    let Some(RecvAncillaryMessage::ScmRights(mut rights)) = ancillary.drain().next() else {
        return Err(Errno::BADMSG.into());
    };
    let device = rights.next().ok_or(Errno::BADMSG)?;
    if rights.next().is_some() || !is_fuse_device(&device)? {
        return Err(Errno::BADMSG.into());
    }
    Ok(device)
}

fn is_fuse_device(device: &OwnedFd) -> io::Result<bool> {
    let stat = fs::fstat(device)?;
    let expected = fs::statat(fs::CWD, c"/dev/fuse", AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(
        FileType::from_raw_mode(stat.st_mode) == FileType::CharacterDevice
            && FileType::from_raw_mode(expected.st_mode) == FileType::CharacterDevice
            && stat.st_rdev == expected.st_rdev,
    )
}

fn wait_for_helper(child: &mut Child) -> io::Result<()> {
    let pid = crate::machine::procs::pin(child.id()).map_err(io::Error::other)?;
    if !crate::machine::procs::exited_within(&pid, DEADLINE).map_err(io::Error::other)? {
        let _ = child.kill();
        let _ = crate::machine::procs::exited_within(&pid, DEADLINE);
        let _ = child.try_wait();
        return Err(Errno::TIMEDOUT.into());
    }
    if child.wait()?.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            "the system FUSE mount helper refused the request",
        ))
    }
}

pub(super) fn connection_ended(fd: &OwnedFd) -> io::Result<bool> {
    let mut waiting = [PollFd::new(fd, PollFlags::empty())];
    let timeout = Timespec {
        tv_sec: DEADLINE.as_secs() as i64,
        tv_nsec: 0,
    };
    poll(&mut waiting, Some(&timeout))?;
    Ok(waiting[0].revents().contains(PollFlags::ERR))
}
