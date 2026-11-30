//! A prepare can ask for its exact producer view without seeing the host queue's writable files.

use super::notice_folder;
use crate::deadline::MonotonicDeadline;
use crate::sandbox::launch::Control;
use nix::sys::socket::{getsockopt, sockopt};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::fs::{
    self, AtFlags, FileType, MemfdFlags, Mode, OFlags, ResolveFlags, StatVfsMountFlags,
};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

pub(super) const PATH: &str = "/dev/fast-gate-producer.sock";
const LIMIT: usize = 8192;
const NAME: &str = "prepare-output-view.sock";
const REPLY_BUDGET: Duration = Duration::from_secs(2);
const PIN: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const DIR: OFlags = PIN.union(OFlags::DIRECTORY);
const WITHIN: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_MAGICLINKS)
    .union(ResolveFlags::NO_XDEV);

pub(super) struct Server {
    listener: UnixListener,
    directory: OwnedFd,
    socket: OwnedFd,
    assigned: String,
    group: Cgroup,
}

impl Server {
    pub(super) fn bind(
        directory: &Path,
        identity: (u64, u64),
        assigned: String,
    ) -> io::Result<Self> {
        let directory = notice_folder(directory, identity, NAME)?;
        let group = Cgroup::current()?;
        // The actual retained path can exceed sockaddr_un's limit. The freshly
        // created socket is still anchored to this opened private run directory.
        let path = format!("/proc/self/fd/{}/{NAME}", directory.as_raw_fd());
        let listener = UnixListener::bind(&path)?;
        let socket = match fs::openat2(&directory, NAME, PIN, Mode::empty(), WITHIN) {
            Ok(socket) => socket,
            Err(why) => {
                let _ = fs::unlinkat(&directory, NAME, AtFlags::empty());
                return Err(why.into());
            }
        };
        let server = Self {
            listener,
            directory,
            socket,
            assigned,
            group,
        };
        fs::chmod(
            format!("/proc/self/fd/{}", server.socket.as_raw_fd()),
            Mode::RUSR | Mode::WUSR,
        )?;
        server.listener.set_nonblocking(true)?;
        Ok(server)
    }

    pub(super) fn socket(&self) -> &OwnedFd {
        &self.socket
    }

    pub(super) fn serve(&self, supervisor: &OwnedFd, cutoff: MonotonicDeadline) -> io::Result<()> {
        let mut events = [
            PollFd::new(supervisor, PollFlags::IN),
            PollFd::new(&self.listener, PollFlags::IN),
        ];
        loop {
            match poll(&mut events, None) {
                Ok(_) if !events[0].revents().is_empty() => return Ok(()),
                Ok(_) if events[1].revents().contains(PollFlags::IN) => {
                    let (peer, _) = match self.listener.accept() {
                        Ok(peer) => peer,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                        Err(e) => return Err(e),
                    };
                    self.reply(peer, supervisor, cutoff);
                }
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
                Ok(_) => return Err(io::Error::other("the prepare query socket failed")),
            }
        }
    }

    fn reply(&self, peer: UnixStream, supervisor: &OwnedFd, cutoff: MonotonicDeadline) {
        let Some(end) = MonotonicDeadline::after(REPLY_BUDGET).map(|end| cutoff.min(end)) else {
            return;
        };
        let mut io = Control {
            stream: &peer,
            cutoff: end,
        };
        let verified = self.verify(&peer, &mut io, supervisor);
        if let Ok(root) = verified {
            let _ = io
                .write_all(&[1])
                .and_then(|()| send(&mut io, root.as_bytes()));
        } else {
            let _ = io.write_all(&[0]);
        }
    }

    fn verify(
        &self,
        peer: &UnixStream,
        io: &mut Control<'_>,
        supervisor: &OwnedFd,
    ) -> io::Result<String> {
        let creds = getsockopt(peer, sockopt::PeerCredentials)?;
        let task = getsockopt(peer, sockopt::PeerPidfd)?;
        if creds.uid() != rustix::process::geteuid().as_raw()
            || ready(supervisor, Duration::ZERO)?
            || !self.group.contains(creds.pid(), &task)?
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        io.write_all(&[1])?;
        if receive(io)? != self.assigned || ready(supervisor, Duration::ZERO)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let root = host_view(&self.assigned, io.cutoff)?;
        if ready(supervisor, Duration::ZERO)? || !self.group.contains(creds.pid(), &task)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(root)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let current = fs::statat(&self.directory, NAME, AtFlags::SYMLINK_NOFOLLOW);
        if let (Ok(found), Ok(owned)) = (current, fs::fstat(&self.socket))
            && (found.st_dev, found.st_ino) == (owned.st_dev, owned.st_ino)
        {
            let _ = fs::unlinkat(&self.directory, NAME, AtFlags::empty());
        }
    }
}

pub(super) fn retire(path: &Path, identity: (u64, u64)) -> io::Result<()> {
    let directory = notice_folder(path, identity, NAME)?;
    match fs::statat(&directory, NAME, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Err(why) => Err(why.into()),
        Ok(socket)
            if FileType::from_raw_mode(socket.st_mode) == FileType::Socket
                && socket.st_uid == rustix::process::geteuid().as_raw()
                && socket.st_nlink == 1 =>
        {
            fs::unlinkat(&directory, NAME, AtFlags::empty()).map_err(Into::into)
        }
        Ok(_) => Err(io::Error::other(
            "the retired prepare producer query socket changed",
        )),
    }
}

pub(in crate::sandbox::launch::writes) fn request(generation: &str) -> io::Result<Option<String>> {
    let socket = match fs::open(PATH, PIN, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(why) => return Err(why.into()),
    };
    if FileType::from_raw_mode(fs::fstat(&socket)?.st_mode) != FileType::Socket
        || !fs::fstatvfs(&socket)?
            .f_flag
            .contains(StatVfsMountFlags::RDONLY)
    {
        return Err(io::Error::other(
            "the prepare producer query socket changed",
        ));
    }
    let cutoff = MonotonicDeadline::after(REPLY_BUDGET).ok_or(io::ErrorKind::TimedOut)?;
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    connect(&fd, &SocketAddrUnix::new(PATH)?)?;
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    let mut io = Control {
        stream: &stream,
        cutoff,
    };
    accepted(&mut io)?;
    send(&mut io, generation.as_bytes())?;
    accepted(&mut io)?;
    receive(&mut io).map(Some)
}

fn accepted(io: &mut Control<'_>) -> io::Result<()> {
    let mut reply = [0];
    io.read_exact(&mut reply)?;
    if reply != [1] {
        return Err(io::Error::other("the prepare producer query was refused"));
    }
    Ok(())
}

fn send(io: &mut Control<'_>, bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    io.write_all(&len.to_le_bytes())?;
    io.write_all(bytes)
}

fn receive(io: &mut Control<'_>) -> io::Result<String> {
    let mut length = [0; 4];
    io.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    io.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(io::Error::other)
}

fn host_view(generation: &str, cutoff: MonotonicDeadline) -> io::Result<String> {
    let output = File::from(fs::memfd_create(
        c"fast-gate-producer-query",
        MemfdFlags::CLOEXEC,
    )?);
    let mut child = crate::process::reaper::spawn(
        Command::new("/proc/self/exe")
            .args(["__output-view", "producer", generation])
            .stdin(Stdio::null())
            .stdout(output.try_clone()?),
    )?;
    let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())?;
    let exited = cutoff.time_left().and_then(|left| ready(&pidfd, left));
    if !matches!(&exited, Ok(true)) {
        let _ = pidfd_send_signal(&pidfd, Signal::KILL);
        return Err(exited
            .err()
            .unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
    }
    if !child.wait()?.success() {
        return Err(io::Error::other(
            "the enclosing producer could not be verified",
        ));
    }
    use std::os::unix::fs::FileExt;
    let mut bytes = [0; LIMIT + 1];
    let length = output.read_at(&mut bytes, 0)?;
    if length > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    String::from_utf8(bytes[..length].to_vec()).map_err(io::Error::other)
}

fn ready(fd: &OwnedFd, wait: Duration) -> io::Result<bool> {
    let mut events = [PollFd::new(fd, PollFlags::IN)];
    let delay = Timespec {
        tv_sec: i64::try_from(wait.as_secs()).map_err(io::Error::other)?,
        tv_nsec: i64::from(wait.subsec_nanos()),
    };
    Ok(poll(&mut events, Some(&delay))? != 0)
}

struct Cgroup {
    filesystem: OwnedFd,
    own: OwnedFd,
}

impl Cgroup {
    fn current() -> io::Result<Self> {
        let filesystem = fs::open("/sys/fs/cgroup", DIR, Mode::empty())?;
        if fs::fstatfs(&filesystem)?.f_type != 0x6367_7270 {
            return Err(io::Error::other("the prepare needs a cgroup v2 scope"));
        }
        let own = group(&filesystem, Path::new("/proc/self/cgroup"))?;
        Ok(Self { filesystem, own })
    }

    fn contains(&self, pid: i32, task: &OwnedFd) -> io::Result<bool> {
        if pid <= 0 || ready(task, Duration::ZERO)? {
            return Ok(false);
        }
        let peer = group(
            &self.filesystem,
            &PathBuf::from(format!("/proc/{pid}/cgroup")),
        )?;
        let (own, peer) = (fs::fstat(&self.own)?, fs::fstat(&peer)?);
        Ok(own.st_nlink > 0
            && (own.st_dev, own.st_ino) == (peer.st_dev, peer.st_ino)
            && !ready(task, Duration::ZERO)?)
    }
}

fn group(root: impl AsFd, record: &Path) -> io::Result<OwnedFd> {
    let text = std::fs::read_to_string(record)?;
    let relative = text
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .map(Path::new)
        .filter(|path| {
            path.components()
                .all(|part| matches!(part, Component::Normal(_)))
        })
        .ok_or_else(|| io::Error::other("the prepare cgroup could not be identified"))?;
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    Ok(fs::openat2(root, relative, DIR, Mode::empty(), WITHIN)?)
}
