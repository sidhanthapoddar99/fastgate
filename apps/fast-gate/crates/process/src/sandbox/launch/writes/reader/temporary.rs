//! Project the queue's charged job tmpfs at /tmp without exposing the host's /tmp.

use super::super::{Root, mounts::bind, open_dir};
use crate::sandbox::launch::mount_namespace_prefix;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, Mode, OFlags, ResolveFlags, StatVfsMountFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    io,
    path::{Component, Path, PathBuf},
    process::Command,
};

const TMP: &str = "/tmp";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Temporary {
    device: u64,
    inode: u64,
}

impl Temporary {
    pub(super) fn claim(path: &Path, roots: &mut [Root]) -> io::Result<(Self, OwnedFd)> {
        let control = std::env::var_os("FG_TEMP_CONTROL")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("the reader has no charged temporary directory"))?;
        if path != control.join("data") {
            return Err(io::Error::other(
                "the reader's temporary directory is outside its charge",
            ));
        }
        let fd = open_dir(path)?;
        let identity = Self::read(&fd)?;
        let root = roots
            .iter_mut()
            .find(|root| matches!(root, Root::Directory(directory) if directory == path))
            .ok_or_else(|| io::Error::other("the reader has no writable temporary grant"))?;
        *root = Root::Directory(TMP.into());
        Ok((identity, fd))
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        if Self::read(open_dir(Path::new(TMP))?)? != *self {
            return Err(io::Error::other(
                "the reader's private /tmp changed before exec",
            ));
        }
        Ok(())
    }

    fn read(fd: impl AsFd) -> io::Result<Self> {
        let stat = fs::fstat(&fd)?;
        if fs::fstatfs(&fd)?.f_type != 0x0102_1994
            || fs::fstatvfs(&fd)?
                .f_flag
                .contains(StatVfsMountFlags::RDONLY)
            || stat.st_uid != rustix::process::geteuid().as_raw()
            || stat.st_mode & 0o7777 != 0o700
        {
            return Err(io::Error::other(
                "the reader needs a private writable tmpfs directory",
            ));
        }
        Ok(Self {
            device: stat.st_dev,
            inode: stat.st_ino,
        })
    }
}

pub(super) fn mounts(
    temp: OwnedFd,
    roots: &[Root],
    payload: &Command,
) -> io::Result<(Vec<OsString>, Vec<OwnedFd>)> {
    let tmp = Path::new(TMP);
    if let Some(root) = roots
        .iter()
        .map(Root::path)
        .find(|path| *path != tmp && path.starts_with(tmp))
    {
        return Err(io::Error::other(format!(
            "the reader's writable path '{}' is inside host /tmp",
            root.display(),
        )));
    }
    let cwd = std::env::current_dir()?;
    if cwd == tmp {
        return Err(io::Error::other("the reader cannot start in host /tmp"));
    }
    let path = payload
        .get_envs()
        .find(|(name, _)| *name == "PATH")
        .and_then(|(_, value)| value.map(OsStr::to_owned))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let inputs = [cwd, PathBuf::from(payload.get_program())]
        .into_iter()
        .chain(std::env::split_paths(&path))
        .filter_map(|path| tmp_entry(&path))
        .collect::<BTreeSet<_>>();
    let mut argv = mount_namespace_prefix();
    argv.extend(["--bind", "/", "/"].map(OsString::from));
    bind(&mut argv, &temp, tmp, "--bind-fd")?;
    let mut pins = vec![temp];
    // Preserve an explicitly used checkout or tool under host /tmp as a
    // read-only input. All other names in /tmp belong to the current job.
    for path in inputs {
        let fd = fs::openat2(
            fs::CWD,
            &path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        bind(&mut argv, &fd, &path, "--ro-bind-fd")?;
        pins.push(fd);
    }
    Ok((argv, pins))
}

fn tmp_entry(path: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(TMP).ok()?;
    let Component::Normal(name) = rest.components().next()? else {
        return None;
    };
    Some(Path::new(TMP).join(name))
}
