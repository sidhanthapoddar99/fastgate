//! The trusted child entered by the namespace launcher before it authorizes the payload.

use super::environment;
use crate::sandbox::{self, AccessMode, Grant, SharedMemoryBaseline};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, IoSlice, Read},
    num::NonZeroU64,
    os::{
        fd::AsFd,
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
    clean_descriptors()?;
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
    let digest = current_image()?;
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
    report_root(&controller, &root, digest)?;
    let mut reply = [0];
    controller.read_exact(&mut reply)?;
    if reply != [EXECUTE] {
        return Err(io::Error::other("the supervisor did not authorize exec"));
    }
    let environment = environment::read(&mut controller)?;
    sandbox::replace_stdin(null.as_fd())?;
    drop((controller, root, shm, null));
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

fn report_root(controller: &UnixStream, root: &File, helper: [u8; 32]) -> io::Result<()> {
    let mut bytes = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut message = SendAncillaryBuffer::new(&mut bytes);
    let fds = [root.as_fd()];
    let mut ready = [READY; 33];
    ready[1..].copy_from_slice(&helper);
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

fn clean_descriptors() -> io::Result<()> {
    let directory = std::path::Path::new("/proc/self/fd");
    let inherited = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    for fd in inherited {
        if ["0", "1", "2"].iter().any(|stdio| fd == *stdio) {
            continue;
        }
        // The glob can include its own descriptor, which is already closed after collection.
        match fs::symlink_metadata(directory.join(&fd)) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => {}
            Err(why) => return Err(why),
            Ok(_) => {
                return Err(io::Error::other(
                    "an unexpected descriptor reached the launcher",
                ));
            }
        }
    }
    Ok(())
}
