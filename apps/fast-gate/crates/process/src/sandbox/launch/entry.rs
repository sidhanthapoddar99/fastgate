//! The trusted child entered by the namespace launcher before it authorizes the payload.

use super::payload_io::PipeProof;
use super::{ambient, control::Control, environment};
use crate::deadline::MonotonicDeadline;
use crate::sandbox::{self, AccessMode, Grant, SharedMemoryBaseline};
use rustix::fs::{self, Dir, FileType, OFlags};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, IoSlice, Read},
    num::NonZeroU64,
    os::{
        fd::{AsFd, AsRawFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::{Command, ExitCode},
};

pub(super) const DISPATCH: &str = "__protected_exec";
pub(super) const READY: u8 = b'R';
pub(super) const EXECUTE: u8 = b'E';

#[derive(Deserialize, Serialize)]
pub(super) struct Setup {
    pub root: PathBuf,
    pub cutoff: MonotonicDeadline,
    pub shm: SharedMemoryBaseline,
    pub shm_limit: NonZeroU64,
    pub declare_machine: bool,
    pub trace: Option<TraceSink>,
    pub pipes: Option<PipeProof>,
    pub argv0: Option<std::ffi::OsString>,
    pub mount: Option<super::MountPolicy>,
    pub inherited: Option<super::Inherited>,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct TraceSink {
    device: u64,
    inode: u64,
}

impl TraceSink {
    pub fn identify(fd: impl AsFd) -> io::Result<Self> {
        let stat = fs::fstat(&fd)?;
        let flags = fs::fcntl_getfl(fd)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Fifo
            || flags & OFlags::ACCMODE != OFlags::WRONLY
        {
            return Err(io::Error::other(
                "the protected descriptor is not a write-only pipe",
            ));
        }
        Ok(Self {
            device: stat.st_dev,
            inode: stat.st_ino,
        })
    }

    fn verify_trace(self) -> io::Result<()> {
        if self != Self::identify(std::io::stderr())? {
            return Err(io::Error::other("the trace descriptor changed before exec"));
        }
        Ok(())
    }
}

pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let role = args.next()?;
    if role == environment::EXPLICIT {
        return Some(environment::enter(args));
    }
    if role == super::writes::DISPATCH {
        return Some(super::writes::enter(args));
    }
    if role != DISPATCH {
        return None;
    }
    let error = (|| {
        let config = args.next().ok_or(io::ErrorKind::InvalidInput)?;
        let config = config.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        let setup: Setup = serde_json::from_str(config)?;
        let program = PathBuf::from(args.next().ok_or(io::ErrorKind::InvalidInput)?);
        execute(&setup, program, args.collect())
    })()
    .expect_err("a successful exec cannot return");
    eprintln!("fast-gate protected launch: {error}");
    Some(ExitCode::from(3))
}

fn execute(setup: &Setup, program: PathBuf, argv: Vec<std::ffi::OsString>) -> io::Result<()> {
    setup.cutoff.time_left()?;
    clean_descriptors(Dir::new(File::open("/proc/self/fd")?)?)?;
    let scope = program
        .strip_prefix(&setup.root)
        .map_err(io::Error::other)?;
    if scope.as_os_str().is_empty()
        || scope
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let fd = rustix::io::fcntl_dupfd_cloexec(std::io::stdin(), 3)?;
    let controller = UnixStream::from(fd);
    let mut control = Control {
        stream: &controller,
        cutoff: setup.cutoff,
    };
    if let Some(inherited) = &setup.inherited {
        inherited.verify()?;
        inherited.apply_umask();
        if std::env::current_dir()? != setup.root {
            return Err(io::Error::other("the protected working directory changed"));
        }
    }
    if let Some(trace) = setup.trace {
        trace.verify_trace()?;
    }
    let payload_stdin = setup
        .pipes
        .map(|proof| proof.receive(&control))
        .transpose()?;
    if setup.pipes.is_none() {
        prepare_null_outputs(setup.trace.is_some())?;
    }
    let root = File::open(&setup.root)?;
    if let Some(policy) = setup.mount {
        policy.verify_projection(&root)?;
    }
    let shm = setup.shm.verify_private(setup.shm_limit)?;
    let null = File::open("/dev/null")?;
    let descriptors = Dir::new(File::open("/proc/self/fd")?)?;
    let digest = current_image()?;
    let machine = if setup.declare_machine {
        ambient::current_machine()?
    } else {
        [0; 32]
    };
    sandbox::enforce(&[
        Grant {
            fd: root.as_fd(),
            access: AccessMode::ReadOnly,
        },
        Grant {
            fd: shm.as_fd(),
            access: AccessMode::Scratch,
        },
        Grant {
            fd: null.as_fd(),
            access: AccessMode::Null,
        },
    ])?;
    report_root(&control, &root, digest, machine)?;
    let environment = receive_permission(&mut control)?;
    if let Some(stdin) = payload_stdin {
        sandbox::replace_stdin(stdin.as_fd())?;
        setup.pipes.expect("payload pipe proof").verify()?;
    } else {
        sandbox::replace_stdin(null.as_fd())?;
        verify_null(std::io::stdin(), OFlags::RDONLY)?;
        verify_null_outputs()?;
    }
    drop((controller, root, shm, null));
    clean_descriptors(descriptors)?;
    let mut command = Command::new(program);
    command.args(argv).env_clear().envs(environment);
    if let Some(argv0) = &setup.argv0 {
        command.arg0(argv0);
    }
    exec_before(&mut command, setup.cutoff)
}

fn receive_permission(control: &mut Control<'_>) -> io::Result<environment::Variables> {
    let mut reply = [0];
    control.read_exact(&mut reply)?;
    if reply != [EXECUTE] {
        return Err(io::Error::other("the supervisor did not authorize exec"));
    }
    environment::read(control)
}

fn exec_before(command: &mut Command, cutoff: MonotonicDeadline) -> io::Result<()> {
    cutoff.time_left()?;
    Err(command.exec())
}

fn current_image() -> io::Result<[u8; 32]> {
    let mut reader = BufReader::new(File::open("/proc/self/exe")?);
    let mut digest = Sha256::new();
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return Ok(digest.finalize().into());
        }
        digest.update(bytes);
        let count = bytes.len();
        reader.consume(count);
    }
}

fn report_root(
    controller: &Control<'_>,
    root: &File,
    helper: [u8; 32],
    machine: [u8; 32],
) -> io::Result<()> {
    let mut bytes = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut message = SendAncillaryBuffer::new(&mut bytes);
    let fds = [root.as_fd()];
    let mut ready = [READY; 65];
    ready[1..33].copy_from_slice(&helper);
    ready[33..].copy_from_slice(&machine);
    controller.before_write()?;
    let sent = message.push(SendAncillaryMessage::ScmRights(&fds))
        && controller.finish(
            sendmsg(
                controller.stream,
                &[IoSlice::new(&ready)],
                &mut message,
                SendFlags::empty(),
            )
            .map_err(io::Error::from),
        )? == ready.len();
    if !sent {
        return Err(io::Error::other(
            "could not report the entered mount descriptor",
        ));
    }
    Ok(())
}

pub(super) fn clean_descriptors(directory: Dir) -> io::Result<()> {
    let scanning = directory.fd()?.as_raw_fd().to_string();
    for entry in directory {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if !matches!(name, b"." | b".." | b"0" | b"1" | b"2") && name != scanning.as_bytes() {
            return Err(io::Error::other(
                "an unexpected descriptor reached the launcher",
            ));
        }
    }
    Ok(())
}

fn prepare_null_outputs(traced: bool) -> io::Result<()> {
    if traced {
        let null = File::options().write(true).open("/dev/null")?;
        verify_null(&null, OFlags::WRONLY)?;
        nix::unistd::dup2_stderr(null)?;
    }
    verify_null_outputs()
}

fn verify_null_outputs() -> io::Result<()> {
    verify_null(std::io::stdout(), OFlags::WRONLY)?;
    verify_null(std::io::stderr(), OFlags::WRONLY)
}

pub(super) fn verify_null(fd: impl AsFd, access: OFlags) -> io::Result<()> {
    let stat = fs::fstat(&fd)?;
    let flags = fs::fcntl_getfl(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::CharacterDevice
        || stat.st_rdev != fs::makedev(1, 3)
        || flags & OFlags::ACCMODE != access
        || flags.contains(OFlags::PATH)
    {
        return Err(io::Error::other(
            "a standard descriptor is not its verified null sink",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
