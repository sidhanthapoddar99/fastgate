//! Enter the sealed launcher's write profile while preserving ordinary checkout reads.

mod mounts;
mod query;
mod reader;

pub(in crate::sandbox::launch) use query::READER_LOCATION;
pub use query::{QueryBinding, QueryRole};

use super::entry;
use crate::deadline::MonotonicDeadline;
use crate::sandbox::{self, AccessMode, Grant};
use rustix::fs::{self, Dir, Mode, OFlags, ResolveFlags};
use std::{
    ffi::OsStr,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{net::UnixStream, process::ExitStatusExt},
    },
    path::{Component, Path, PathBuf},
    process::{Command, ExitCode, ExitStatus},
};

pub(super) const DISPATCH: &str = "__protected_write_exec";
pub(super) const PREPARE: &str = "__protected_prepare";
pub(super) const PREPARE_EXEC: &str = "__protected_prepare_exec";
pub(super) const READER: &str = "__protected_reader";

const DIR: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
const NO_LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);
const BENEATH: ResolveFlags = NO_LINKS
    .union(ResolveFlags::BENEATH)
    .union(ResolveFlags::NO_XDEV);

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub enum Root {
    Directory(PathBuf),
    File(PathBuf),
    CacheDirectory { backing: PathBuf, path: PathBuf },
    CacheFile { backing: PathBuf, path: PathBuf },
}

impl Root {
    fn path(&self) -> &Path {
        match self {
            Self::Directory(path)
            | Self::File(path)
            | Self::CacheDirectory { path, .. }
            | Self::CacheFile { path, .. } => path,
        }
    }

    fn is_directory(&self) -> bool {
        matches!(self, Self::Directory(_) | Self::CacheDirectory { .. })
    }

    fn open(&self) -> io::Result<(OwnedFd, AccessMode)> {
        match self {
            Self::Directory(path) | Self::CacheDirectory { backing: path, .. } => {
                Ok((open_dir(path)?, AccessMode::Scratch))
            }
            Self::File(path) | Self::CacheFile { backing: path, .. } => Ok((
                fs::openat2(
                    fs::CWD,
                    path,
                    OFlags::PATH | OFlags::CLOEXEC,
                    Mode::empty(),
                    NO_LINKS,
                )?,
                AccessMode::WriteFile,
            )),
        }
    }
}

pub fn reader_prefix(
    roots: &[Root],
    env: &mut [(String, String)],
    cutoff: MonotonicDeadline,
    folder: (PathBuf, (u64, u64)),
    reader: &QueryBinding,
    temporary: &Path,
) -> io::Result<Vec<String>> {
    let mut prefix = protected_prefix(READER, roots, env)?;
    prefix.splice(
        2..2,
        [
            serde_json::to_string(&cutoff)?,
            serde_json::to_string(&folder)?,
            serde_json::to_string(reader)?,
            serde_json::to_string(temporary)?,
        ],
    );
    Ok(prefix)
}

pub fn prepare_prefix(
    roots: &[Root],
    env: &mut [(String, String)],
    cutoff: crate::deadline::MonotonicDeadline,
    receipt: (PathBuf, (u64, u64), String),
    declared: &[PathBuf],
    producer: Option<&QueryBinding>,
) -> io::Result<Vec<String>> {
    let mut prefix = protected_prefix(PREPARE, roots, env)?;
    prefix.insert(4, serde_json::to_string(&cutoff)?);
    prefix.insert(5, serde_json::to_string(&receipt)?);
    prefix.insert(6, serde_json::to_string(declared)?);
    prefix.insert(7, serde_json::to_string(&producer)?);
    Ok(prefix)
}

/// A sandboxed job's queue lookup is served by its outer launcher.
pub fn output_query(role: QueryRole, generation: &str) -> io::Result<Option<String>> {
    query::request(role, generation)
}

/// Remove a query name left by a launcher whose process tree has retired.
pub fn retire_output_query(path: &Path, identity: (u64, u64), role: QueryRole) -> io::Result<()> {
    query::retire(path, identity, role)
}

fn protected_prefix(
    role: &str,
    roots: &[Root],
    env: &mut [(String, String)],
) -> io::Result<Vec<String>> {
    let current = std::env::current_exe()?;
    let argv = vec![
        current.into_os_string().into_string().map_err(|_| {
            io::Error::other("the sealed launcher path cannot be passed as Unicode")
        })?,
        role.into(),
        serde_json::to_string(roots)?,
        super::environment::carry(env)?,
        "--".into(),
    ];
    Ok(argv)
}

/// Creates or opens a declared directory beneath its pinned parent. No directory lookup follows
/// a symlink or crosses a mount, and each component is opened from the verified previous one.
pub fn directory(base: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut fd = open_dir(base)?;
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(io::Error::other(
                "a declared write directory must be relative",
            ));
        };
        fd = match fs::openat2(&fd, name, DIR, Mode::empty(), BENEATH) {
            Ok(child) => child,
            Err(rustix::io::Errno::NOENT) => {
                match fs::mkdirat(&fd, name, Mode::RWXU) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(why) => return Err(why.into()),
                }
                fs::openat2(&fd, name, DIR, Mode::empty(), BENEATH)?
            }
            Err(why) => return Err(why.into()),
        };
    }
    Ok(base.join(relative))
}

/// Precreate an exact lock file so its payload can open it without the right to create siblings.
pub fn file(base: &Path, relative: &Path) -> io::Result<PathBuf> {
    let name = relative
        .file_name()
        .ok_or_else(|| io::Error::other("a declared writable file needs a name"))?;
    let parent = directory(base, relative.parent().unwrap_or(Path::new("")))?;
    let handle = open_dir(&parent)?;
    let created = fs::openat(
        &handle,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    );
    match created {
        Ok(_) | Err(rustix::io::Errno::EXIST) => Ok(parent.join(name)),
        Err(why) => Err(why.into()),
    }
}

fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    if !path.is_absolute() {
        return Err(io::Error::other(
            "a write grant needs an absolute directory",
        ));
    }
    Ok(fs::openat2(fs::CWD, path, DIR, Mode::empty(), NO_LINKS)?)
}

pub(super) fn enter(role: &OsStr, mut args: impl Iterator<Item = std::ffi::OsString>) -> ExitCode {
    let result = if role == PREPARE_EXEC {
        mounts::execute(&mut args)
    } else if role == READER {
        reader::launch(&mut args)
    } else if role == DISPATCH {
        reader::execute(&mut args)
    } else {
        execute_prepare(&mut args)
    };
    match result {
        Ok(code) => code,
        Err(why) => {
            eprintln!("fast-gate sealed write launcher: {why}");
            ExitCode::from(3)
        }
    }
}

fn execute_prepare(args: &mut impl Iterator<Item = std::ffi::OsString>) -> io::Result<ExitCode> {
    let roots: Vec<Root> = serde_json::from_str(&take_text(args)?)?;
    let keys: Vec<String> = serde_json::from_str(&take_text(args)?)?;
    let cutoff = serde_json::from_str(&take_text(args)?)?;
    let receipt = serde_json::from_str(&take_text(args)?)?;
    let declared: Vec<PathBuf> = serde_json::from_str(&take_text(args)?)?;
    let producer = serde_json::from_str(&take_text(args)?)?;
    if roots.is_empty() {
        return Err(io::Error::other(
            "the sealed write launcher needs writable roots",
        ));
    }
    let command = payload(args, &keys)?;
    verify_launcher_io()?;
    mounts::launch(roots, command, cutoff, receipt, &declared, producer)
}

fn payload(
    args: &mut impl Iterator<Item = std::ffi::OsString>,
    keys: &[String],
) -> io::Result<Command> {
    if args.next().as_deref() != Some(OsStr::new("--")) {
        return Err(io::Error::other(
            "the sealed write launcher needs a command",
        ));
    }
    let program = args
        .next()
        .ok_or_else(|| io::Error::other("no protected command"))?;
    let mut command = Command::new(program);
    command.args(args);
    super::environment::restore(&mut command, keys)?;
    Ok(command)
}

fn verify_launcher_io() -> io::Result<()> {
    verify_output_io()?;
    verify_pipe_or_null(std::io::stdin().as_fd(), OFlags::RDONLY)
        .map_err(|why| io::Error::other(format!("verify launcher stdin: {why}")))
}

fn verify_output_io() -> io::Result<()> {
    entry::clean_descriptors(Dir::new(std::fs::File::open("/proc/self/fd")?)?)
        .map_err(|why| io::Error::other(format!("verify launcher descriptors: {why}")))?;
    for (fd, access, name) in [
        (std::io::stdout().as_fd(), OFlags::WRONLY, "stdout"),
        (std::io::stderr().as_fd(), OFlags::WRONLY, "stderr"),
    ] {
        verify_pipe_or_null(fd, access)
            .map_err(|why| io::Error::other(format!("verify launcher {name}: {why}")))?;
    }
    Ok(())
}

fn status_stream() -> io::Result<UnixStream> {
    rustix::io::fcntl_dupfd_cloexec(std::io::stdin(), 3)
        .map(UnixStream::from)
        .map_err(Into::into)
}

fn use_null_input() -> io::Result<()> {
    let input = std::fs::File::open("/dev/null")?;
    super::super::replace_stdin(input.as_fd())?;
    verify_pipe_or_null(std::io::stdin(), OFlags::RDONLY)
}

fn enforce_writes(
    mut handles: Vec<(OwnedFd, AccessMode)>,
    broker: Option<OwnedFd>,
) -> io::Result<()> {
    for name in ["/dev/null", "/dev/zero", "/dev/full"] {
        let fd = fs::openat2(
            fs::CWD,
            name,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            NO_LINKS,
        )?;
        handles.push((fd, AccessMode::SinkDevice));
    }
    let needs_broker = broker.is_some();
    if let Some(fd) = broker {
        handles.push((fd, AccessMode::QuerySocket));
    }
    let grants = handles
        .iter()
        .map(|(fd, access)| Grant {
            fd: fd.as_fd(),
            access: *access,
        })
        .collect::<Vec<_>>();
    sandbox::enforce_writes(&grants, needs_broker)
}

fn notice_folder(path: &Path, identity: (u64, u64), name: &str) -> io::Result<OwnedFd> {
    let folder = open_dir(path)?;
    let stat = fs::fstat(&folder)?;
    if (stat.st_dev, stat.st_ino) != identity
        || stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & 0o077 != 0
        || !matches!(
            Path::new(name).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
    {
        return Err(io::Error::other("the launcher receipt directory changed"));
    }
    Ok(folder)
}

fn payload_exit(status: ExitStatus) -> io::Result<ExitCode> {
    if let Some(signal) = status.signal() {
        let signal = nix::sys::signal::Signal::try_from(signal)?;
        nix::sys::signal::raise(signal)?;
        return Err(io::Error::other(
            "the signal did not terminate the launcher",
        ));
    }
    Ok(ExitCode::from(shell_code(status)))
}

fn shell_code(status: ExitStatus) -> u8 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
        .try_into()
        .unwrap_or(3)
}

fn take_text(args: &mut impl Iterator<Item = std::ffi::OsString>) -> io::Result<String> {
    args.next()
        .and_then(|arg| arg.into_string().ok())
        .ok_or_else(|| io::Error::other("the sealed write launcher needs a valid setup"))
}

fn verify_pipe_or_null(fd: impl AsFd, access: OFlags) -> io::Result<()> {
    let stat = fs::fstat(&fd)?;
    let flags = fs::fcntl_getfl(&fd)?;
    if fs::FileType::from_raw_mode(stat.st_mode) == fs::FileType::Fifo
        && flags & OFlags::ACCMODE == access
    {
        return Ok(());
    }
    entry::verify_null(fd, access)
}
