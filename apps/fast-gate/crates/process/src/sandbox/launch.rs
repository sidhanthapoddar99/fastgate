//! Enter a provider's source mount and authorize one payload through a private socket.

mod entry;

pub use entry::dispatch;

use entry::{DISPATCH, EXECUTE, READY, Setup};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, recvmsg};
use std::{
    ffi::OsString,
    io::{self, IoSliceMut, Write},
    num::NonZeroU64,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::Stdio,
    time::Instant,
};

use super::SharedMemoryBaseline;

pub const MOUNTED_HELPER: &str = "/fast-gate-cache-exec";

pub struct Command<'a> {
    pub helper: &'a Path,
    pub provider: &'a Path,
    pub logical_root: &'a Path,
    pub private_shm_bytes: NonZeroU64,
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub trace_pipe: Option<(&'a Path, &'a Path)>,
}

pub struct Pending {
    argv: Vec<OsString>,
    child: Option<UnixStream>,
    supervisor: UnixStream,
}

impl Pending {
    /// The tracer, if requested, runs inside the namespace and outside the restricted payload.
    pub fn new(command: &Command<'_>, trace: &[String]) -> io::Result<Self> {
        let config = serde_json::to_string(&Setup {
            root: command.logical_root.to_owned(),
            shm: SharedMemoryBaseline::capture()?,
            shm_limit: command.private_shm_bytes,
        })?;
        let mut argv: Vec<OsString> = [
            "/usr/bin/bwrap",
            "--unshare-user",
            "--unshare-ipc",
            "--unshare-net",
            "--disable-userns",
            "--cap-drop",
            "ALL",
            "--die-with-parent",
            "--clearenv",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--ro-bind",
            "/proc",
            "/proc",
            "--dev",
            "/dev",
            "--perms",
            "1777",
            "--size",
        ]
        .map(OsString::from)
        .into();
        argv.push(command.private_shm_bytes.to_string().into());
        argv.extend(["--tmpfs", "/dev/shm", "--ro-bind"].map(OsString::from));
        argv.extend(
            [
                command.provider.as_os_str(),
                command.logical_root.as_os_str(),
            ]
            .map(OsString::from),
        );
        argv.extend([
            "--ro-bind".into(),
            command.helper.as_os_str().into(),
            MOUNTED_HELPER.into(),
        ]);
        if let Some((from, to)) = command.trace_pipe {
            if !to.is_absolute()
                || to.starts_with(command.logical_root)
                || command.logical_root.starts_with(to)
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            argv.extend([
                "--bind".into(),
                from.as_os_str().into(),
                to.as_os_str().into(),
            ]);
        }
        argv.extend([
            "--chdir".into(),
            command.logical_root.as_os_str().into(),
            "--".into(),
        ]);
        argv.extend(trace.iter().map(OsString::from));
        argv.extend([
            MOUNTED_HELPER.into(),
            DISPATCH.into(),
            config.into(),
            command.program.as_os_str().into(),
        ]);
        argv.extend_from_slice(command.args);
        let (supervisor, child) = UnixStream::pair()?;
        Ok(Self {
            argv,
            child: Some(child),
            supervisor,
        })
    }

    pub fn argv(&self) -> &[OsString] {
        &self.argv
    }

    pub fn take_stdin(&mut self) -> io::Result<Stdio> {
        self.child
            .take()
            .map(OwnedFd::from)
            .map(Stdio::from)
            .ok_or_else(|| io::Error::other("the protected control socket was already attached"))
    }

    /// The provider checks the actual directory descriptor before allowing the child to exec.
    /// Retain the returned descriptor until verified retirement.
    pub fn authorize(
        mut self,
        deadline: Instant,
        check: impl FnOnce(&OwnedFd) -> io::Result<()>,
    ) -> io::Result<OwnedFd> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || self.child.is_some() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.supervisor.set_read_timeout(Some(left))?;
        let root = receive_root(&self.supervisor)?;
        check(&root)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.supervisor.write_all(&[EXECUTE])?;
        Ok(root)
    }
}

fn receive_root(controller: &UnixStream) -> io::Result<OwnedFd> {
    let mut capacity = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut capacity);
    let mut bytes = [0; 1];
    let message = recvmsg(
        controller,
        &mut [IoSliceMut::new(&mut bytes)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    if message.bytes != 1 || bytes != [READY] || message.flags.contains(ReturnFlags::CTRUNC) {
        return Err(io::Error::other("the sandbox did not report a ready view"));
    }
    let files: Vec<_> = control
        .drain()
        .flat_map(|message| match message {
            RecvAncillaryMessage::ScmRights(fds) => fds.collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    let [root] = <[OwnedFd; 1]>::try_from(files)
        .map_err(|_| io::Error::other("expected one mounted root descriptor"))?;
    Ok(root)
}
