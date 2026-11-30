//! The trusted child entered by the namespace launcher before it authorizes the payload.

use super::{ambient, environment};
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
    pub shm: SharedMemoryBaseline,
    pub shm_limit: NonZeroU64,
    pub declare_machine: bool,
    pub trace: Option<TraceSink>,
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
                "the trace descriptor is not a write-only pipe",
            ));
        }
        Ok(Self {
            device: stat.st_dev,
            inode: stat.st_ino,
        })
    }

    fn close_for_payload(self) -> io::Result<()> {
        if self != Self::identify(std::io::stderr())? {
            return Err(io::Error::other("the trace descriptor changed before exec"));
        }
        let null = File::options().write(true).open("/dev/null")?;
        verify_null(&null, OFlags::WRONLY)?;
        nix::unistd::dup2_stderr(null)?;
        Ok(())
    }
}

pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != DISPATCH {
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
    clean_descriptors(Dir::new(File::open("/proc/self/fd")?)?)?;
    if let Some(trace) = setup.trace {
        trace.close_for_payload()?;
    }
    verify_outputs()?;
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
    let mut controller = UnixStream::from(fd);
    let root = File::open(&setup.root)?;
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
    report_root(&controller, &root, digest, machine)?;
    let mut reply = [0];
    controller.read_exact(&mut reply)?;
    if reply != [EXECUTE] {
        return Err(io::Error::other("the supervisor did not authorize exec"));
    }
    let environment = environment::read(&mut controller)?;
    sandbox::replace_stdin(null.as_fd())?;
    drop((controller, root, shm, null));
    verify_null(std::io::stdin(), OFlags::RDONLY)?;
    verify_outputs()?;
    clean_descriptors(descriptors)?;
    Err(Command::new(program)
        .args(argv)
        .env_clear()
        .envs(environment)
        .exec())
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
    controller: &UnixStream,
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
    if !message.push(SendAncillaryMessage::ScmRights(&fds))
        || sendmsg(
            controller,
            &[IoSlice::new(&ready)],
            &mut message,
            SendFlags::empty(),
        )? != ready.len()
    {
        return Err(io::Error::other(
            "could not report the entered mount descriptor",
        ));
    }
    Ok(())
}

fn clean_descriptors(directory: Dir) -> io::Result<()> {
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

fn verify_outputs() -> io::Result<()> {
    verify_null(std::io::stdout(), OFlags::WRONLY)?;
    verify_null(std::io::stderr(), OFlags::WRONLY)
}

fn verify_null(fd: impl AsFd, access: OFlags) -> io::Result<()> {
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
