//! Enter the sealed launcher's write profile while preserving ordinary checkout reads.

mod mounts;

use super::entry;
use crate::sandbox::{self, AccessMode, Grant};
use rustix::fs::{self, Dir, Mode, OFlags, ResolveFlags};
use std::{
    ffi::OsStr,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::process::CommandExt,
    },
    path::{Component, Path, PathBuf},
    process::{Command, ExitCode},
};

pub(super) const DISPATCH: &str = "__protected_write_exec";
pub(super) const PREPARE: &str = "__protected_prepare";
pub(super) const PREPARE_EXEC: &str = "__protected_prepare_exec";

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

pub fn prefix(roots: &[Root], env: &mut [(String, String)]) -> io::Result<Vec<String>> {
    protected_prefix(DISPATCH, roots, env)
}

pub fn prepare_prefix(
    roots: &[Root],
    env: &mut [(String, String)],
    cutoff: crate::deadline::MonotonicDeadline,
    receipt: (PathBuf, (u64, u64), String),
    declared: &[PathBuf],
) -> io::Result<Vec<String>> {
    let mut prefix = protected_prefix(PREPARE, roots, env)?;
    prefix.insert(4, serde_json::to_string(&cutoff)?);
    prefix.insert(5, serde_json::to_string(&receipt)?);
    prefix.insert(6, serde_json::to_string(declared)?);
    Ok(prefix)
}

fn protected_prefix(
    role: &str,
    roots: &[Root],
    env: &mut [(String, String)],
) -> io::Result<Vec<String>> {
    let current = std::env::current_exe()?;
    let mut argv = vec![
        current.into_os_string().into_string().map_err(|_| {
            io::Error::other("the sealed launcher path cannot be passed as Unicode")
        })?,
        role.into(),
        serde_json::to_string(roots)?,
        serde_json::to_string(&env.iter().map(|(name, _)| name).collect::<Vec<_>>())?,
    ];
    // Payload overrides must reach the helper as inert values. For example LD_PRELOAD can
    // affect the payload after Landlock, and cannot load a library into the helper before it.
    for (index, (name, _)) in env.iter_mut().enumerate() {
        *name = carrier(index);
    }
    argv.push("--".into());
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
    } else {
        execute(&mut args, role == PREPARE)
    };
    match result {
        Ok(code) => code,
        Err(why) => {
            eprintln!("fast-gate sealed write launcher: {why}");
            ExitCode::from(3)
        }
    }
}

fn execute(
    args: &mut impl Iterator<Item = std::ffi::OsString>,
    prepare: bool,
) -> io::Result<ExitCode> {
    let roots: Vec<Root> = serde_json::from_str(&take_text(args)?)?;
    let keys: Vec<String> = serde_json::from_str(&take_text(args)?)?;
    let cutoff = if prepare {
        Some((
            serde_json::from_str(&take_text(args)?)?,
            serde_json::from_str(&take_text(args)?)?,
            serde_json::from_str::<Vec<PathBuf>>(&take_text(args)?)?,
        ))
    } else {
        None
    };
    if roots.is_empty() || args.next().as_deref() != Some(OsStr::new("--")) {
        return Err(io::Error::other(
            "the sealed write launcher needs roots and a command",
        ));
    }
    let program = args
        .next()
        .ok_or_else(|| io::Error::other("no protected command"))?;
    let mut command = Command::new(program);
    command.args(args);
    for (index, name) in keys.iter().enumerate() {
        let key = carrier(index);
        let value = std::env::var_os(&key).ok_or_else(|| {
            io::Error::other("a payload environment value was not passed through the guard")
        })?;
        command.env_remove(key).env(name, value);
    }
    entry::clean_descriptors(Dir::new(std::fs::File::open("/proc/self/fd")?)?)
        .map_err(|why| io::Error::other(format!("verify launcher descriptors: {why}")))?;
    for (fd, access, name) in [
        (std::io::stdin().as_fd(), OFlags::RDONLY, "stdin"),
        (std::io::stdout().as_fd(), OFlags::WRONLY, "stdout"),
        (std::io::stderr().as_fd(), OFlags::WRONLY, "stderr"),
    ] {
        verify_pipe_or_null(fd, access)
            .map_err(|why| io::Error::other(format!("verify launcher {name}: {why}")))?;
    }
    if let Some((cutoff, receipt, declared)) = cutoff {
        return mounts::launch(roots, command, cutoff, receipt, &declared);
    }
    let handles = roots
        .iter()
        .map(Root::open)
        .collect::<io::Result<Vec<_>>>()?;
    let null = fs::open(c"/dev/null", OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    let grants = handles
        .iter()
        .map(|(fd, access)| Grant {
            fd: fd.as_fd(),
            access: *access,
        })
        .chain([Grant {
            fd: null.as_fd(),
            access: AccessMode::Null,
        }])
        .collect::<Vec<_>>();
    sandbox::enforce_writes(&grants)?;
    drop((handles, null));
    Err(command.exec())
}

fn carrier(index: usize) -> String {
    format!("FASTGATE_WRITE_VALUE_{index}")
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
