//! Enter a provider's source mount and authorize one payload through a private socket.

mod ambient;
mod control;
mod entry;
mod environment;
mod inherited;
mod mount_policy;
mod payload_io;
pub mod writes;

pub use ambient::DeclaredFacts;
pub use entry::dispatch;
pub use mount_policy::MountPolicy;

use crate::{deadline::MonotonicDeadline, process::capture::OutputPipes};
use control::Control;
use entry::{DISPATCH, EXECUTE, READY, Setup, TraceSink};
pub use environment::explicit_prefix;
use environment::{Environment, Variables};
use inherited::Inherited;
use payload_io::PayloadPipes;
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, recvmsg};
use std::{
    ffi::OsString,
    io::{self, IoSliceMut, Write},
    num::NonZeroU64,
    os::{
        fd::{BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
    process::Stdio,
};

use super::SharedMemoryBaseline;

pub const MOUNTED_HELPER: &str = "/fast-gate-cache-exec";

pub struct Command<'a> {
    pub helper: &'a Path,
    pub helper_digest: [u8; 32],
    pub provider: &'a Path,
    pub logical_root: &'a Path,
    pub private_shm_bytes: NonZeroU64,
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub environment: &'a Variables,
    pub machine: Option<&'a DeclaredFacts>,
    pub trace_output: Option<BorrowedFd<'a>>,
}

pub struct Pending {
    argv: Vec<OsString>,
    child: Option<UnixStream>,
    trace_output: Option<OwnedFd>,
    pipes: Option<PayloadPipes>,
    supervisor: UnixStream,
    environment: Environment,
    helper_digest: [u8; 32],
    machine: [u8; 32],
    cutoff: MonotonicDeadline,
}

/// In-memory proof from the helper executing inside the verified source view.
pub struct Authorized {
    _root: OwnedFd,
    helper: [u8; 32],
    environment: [u8; 32],
}

impl Authorized {
    pub fn matches(&self, helper: &[u8; 32], environment: &Variables) -> bool {
        self.helper == *helper
            && Environment::encode(environment).is_ok_and(|env| env.digest() == self.environment)
    }
}

impl Pending {
    /// The tracer, if requested, runs inside the namespace and outside the restricted payload.
    pub fn new(
        command: &Command<'_>,
        trace: &[String],
        cutoff: MonotonicDeadline,
    ) -> io::Result<Self> {
        Self::prepare(command, trace, cutoff, None)
    }

    /// Give the payload a bounded output pipe separate from the trace pipe.
    pub fn with_output(
        command: &Command<'_>,
        trace: &[String],
        cutoff: MonotonicDeadline,
        bytes: usize,
        argv0: OsString,
        mount: MountPolicy,
    ) -> io::Result<(Self, OutputPipes)> {
        let (capture, [stdout, stderr]) = OutputPipes::open(bytes)?;
        let pipes = PayloadPipes::new(stdout, stderr)?;
        Ok((
            Self::prepare(command, trace, cutoff, Some((pipes, argv0, mount)))?,
            capture,
        ))
    }

    fn prepare(
        command: &Command<'_>,
        trace: &[String],
        cutoff: MonotonicDeadline,
        payload: Option<(PayloadPipes, OsString, MountPolicy)>,
    ) -> io::Result<Self> {
        cutoff.time_left()?;
        if let Some(machine) = command.machine {
            machine.verify_env(command.environment)?;
        }
        let environment = Environment::encode(command.environment)?;
        let trace_output = command
            .trace_output
            .map(|fd| rustix::io::fcntl_dupfd_cloexec(fd, 0))
            .transpose()?;
        let (pipes, argv0, mount) = match payload {
            Some((pipes, argv0, mount)) => (Some(pipes), Some(argv0), Some(mount)),
            None => (None, None, None),
        };
        let config = serde_json::to_string(&Setup {
            root: command.logical_root.to_owned(),
            cutoff,
            shm: SharedMemoryBaseline::capture()?,
            shm_limit: command.private_shm_bytes,
            declare_machine: command.machine.is_some(),
            trace: trace_output.as_ref().map(TraceSink::identify).transpose()?,
            argv0,
            mount,
            inherited: pipes.as_ref().map(|_| Inherited::capture()).transpose()?,
            pipes: pipes.as_ref().map(PayloadPipes::proof).transpose()?,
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
        if let Some(machine) = command.machine {
            argv.extend(
                [
                    "--unshare-uts",
                    "--hostname",
                    machine.hostname(),
                    "--ro-bind",
                    "/sys/fs/cgroup",
                    "/sys/fs/cgroup",
                ]
                .map(OsString::from),
            );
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
            trace_output,
            pipes,
            supervisor,
            environment,
            helper_digest: command.helper_digest,
            machine: command.machine.map_or([0; 32], DeclaredFacts::machine),
            cutoff,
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

    pub fn take_stderr(&mut self) -> Stdio {
        self.trace_output
            .take()
            .map_or_else(Stdio::null, Stdio::from)
    }

    pub fn take_stdout(&mut self) -> Stdio {
        self.pipes
            .as_mut()
            .and_then(|pipes| pipes.stdout.take())
            .map_or_else(Stdio::null, Stdio::from)
    }

    pub fn cutoff(&self) -> MonotonicDeadline {
        self.cutoff
    }

    /// The provider checks the actual directory descriptor before allowing the child to exec.
    /// Retain the returned descriptor until verified retirement.
    pub fn authorize(
        self,
        check: impl FnOnce(&OwnedFd) -> io::Result<()>,
    ) -> io::Result<Authorized> {
        if self.child.is_some() {
            return Err(io::Error::other(
                "the protected control socket was not attached",
            ));
        }
        let mut control = Control {
            stream: &self.supervisor,
            cutoff: self.cutoff,
        };
        if let Some(pipes) = self.pipes {
            pipes.send(&control)?;
        }
        let (root, helper, machine) = receive_root(&control)?;
        if helper != self.helper_digest {
            return Err(io::Error::other("the protected helper image changed"));
        }
        if machine != self.machine {
            return Err(io::Error::other(
                "the entered machine facts differ from the declaration",
            ));
        }
        check(&root)?;
        control.write_all(&[EXECUTE])?;
        self.environment.write(&mut control)?;
        Ok(Authorized {
            _root: root,
            helper,
            environment: self.environment.digest(),
        })
    }
}

fn receive_root(control_socket: &Control<'_>) -> io::Result<(OwnedFd, [u8; 32], [u8; 32])> {
    let mut capacity = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut capacity);
    let mut bytes = [0; 65];
    control_socket.before_read()?;
    let message = control_socket.finish(
        recvmsg(
            control_socket.stream,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        )
        .map_err(io::Error::from),
    )?;
    let ready = message.bytes == bytes.len()
        && bytes[0] == READY
        && !message
            .flags
            .intersects(ReturnFlags::CTRUNC | ReturnFlags::TRUNC);
    let files: Vec<_> = control
        .drain()
        .flat_map(|message| match message {
            RecvAncillaryMessage::ScmRights(fds) => fds.collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    if !ready {
        return Err(io::Error::other("the sandbox did not report a ready view"));
    }
    let [root] = <[OwnedFd; 1]>::try_from(files)
        .map_err(|_| io::Error::other("expected one mounted root descriptor"))?;
    Ok((
        root,
        bytes[1..33].try_into().expect("32-byte helper digest"),
        bytes[33..].try_into().expect("32-byte machine digest"),
    ))
}
