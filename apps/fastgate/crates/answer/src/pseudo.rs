//! Re-read a host setting on its kernel mount, without using a file stamp as proof.

use crate::Refused;
use fastgate_tree::{
    Answer, Ask, Digest, HostFilesystem, Kind, Meta, Object, host_pseudo_ancestor, host_pseudo_path,
};
use rustix::fs::{
    CWD, FileType, Mode, OFlags, PROC_SUPER_MAGIC, ResolveFlags, fstat, fstatfs, openat2,
};
use rustix::io::Errno;
use std::fs::File;
use std::io::Read;
use std::path::Path;

const LIMIT: u64 = 64 * 1024;
const SYSFS_MAGIC: rustix::fs::FsWord = 0x6265_6572;

/// The direct, portable answer of a permitted procfs or sysfs path. No stamp substitutes for
/// reading it: validation reads this path in each pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPseudo {
    Missing(Errno),
    Parent(HostFilesystem),
    Present {
        kind: Kind,
        meta: Meta,
        digest: Option<Digest>,
    },
}

impl HostPseudo {
    pub fn errno(&self) -> Option<Errno> {
        match self {
            Self::Missing(errno) => Some(*errno),
            Self::Parent(_) | Self::Present { .. } => None,
        }
    }

    pub fn kind(&self) -> Option<Kind> {
        match self {
            Self::Present { kind, .. } => Some(*kind),
            Self::Parent(_) => Some(Kind::Directory),
            Self::Missing(_) => None,
        }
    }

    /// Projects the observation for an individual question in a batched plan.
    pub fn answer(&self, ask: Ask) -> Result<Answer, Refused> {
        check_ask(ask)?;
        match self {
            Self::Missing(Errno::NOENT) => Ok(Answer::Absent),
            Self::Missing(errno) => {
                Answer::denied(errno.raw_os_error()).map_err(|_| Refused::PseudoFilesystem)
            }
            Self::Parent(filesystem) if ask.is_host_pseudo_parent() => {
                let mut directory = Object::new(Kind::Directory);
                directory.host_pseudo_parent = Some(*filesystem);
                Ok(Answer::present(directory))
            }
            Self::Present { kind, meta, digest } if !ask.is_host_pseudo_parent() => {
                let mut object = Object::new(*kind);
                if wants_data(ask) {
                    object.meta = Some(*meta);
                    if *kind == Kind::Regular {
                        object.content = Some(digest.ok_or(Refused::PseudoFilesystem)?);
                    }
                }
                Ok(Answer::present(object))
            }
            _ => Err(Refused::PseudoFilesystem),
        }
    }
}

/// Lookup of a permitted absolute path with no links or crossings below the kernel mount.
pub fn host_pseudo(path: &Path, ask: Ask) -> Result<HostPseudo, Refused> {
    if !host_pseudo_question(path, ask) {
        return Err(Refused::PseudoFilesystem);
    }
    let (mount, magic, filesystem) = if path.starts_with("/proc") {
        (Path::new("/proc"), PROC_SUPER_MAGIC, HostFilesystem::Proc)
    } else {
        (Path::new("/sys"), SYSFS_MAGIC, HostFilesystem::Sys)
    };
    let links = ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let root = openat2(
        CWD,
        mount,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        links,
    )
    .map_err(Refused::Errno)?;
    if fstatfs(&root).map_err(Refused::Errno)?.f_type != magic {
        return Err(Refused::PseudoFilesystem);
    }
    let relative = path.strip_prefix(mount).map_err(|_| Refused::NotALabel)?;
    let data = wants_data(ask);
    let parent = ask.is_host_pseudo_parent().then_some(filesystem);
    if relative.as_os_str().is_empty() {
        return observe(File::from(root), false, parent);
    }
    let flags = if parent.is_some() {
        OFlags::PATH | OFlags::DIRECTORY
    } else if data {
        OFlags::RDONLY | OFlags::NONBLOCK
    } else {
        OFlags::PATH
    };
    match openat2(
        &root,
        relative,
        flags | OFlags::CLOEXEC,
        Mode::empty(),
        links | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
    ) {
        Ok(fd) => observe(File::from(fd), data, parent),
        Err(
            errno @ (Errno::NOENT
            | Errno::NOTDIR
            | Errno::NAMETOOLONG
            | Errno::ACCESS
            | Errno::PERM),
        ) => Ok(HostPseudo::Missing(errno)),
        // Our resolution constraints may return ELOOP or EXDEV where the unit would have
        // succeeded. These are refusals, never answers to a query.
        Err(errno) => Err(Refused::Errno(errno)),
    }
}

/// Whether this exact path and question can be verified on the kernel mount.
pub fn host_pseudo_question(path: &Path, ask: Ask) -> bool {
    check_ask(ask).is_ok()
        && if ask.is_host_pseudo_parent() {
            host_pseudo_ancestor(path)
        } else {
            host_pseudo_path(path)
        }
}

fn check_ask(ask: Ask) -> Result<(), Refused> {
    let direct = Ask::EXISTS | Ask::STAT | Ask::READ;
    let all = direct | Ask::ENTER | Ask::HOST_PSEUDO_PARENT;
    if ask.is_host_pseudo_parent() || all.contains(ask) && ask.intersects(direct) {
        Ok(())
    } else {
        Err(Refused::PseudoFilesystem)
    }
}

fn wants_data(ask: Ask) -> bool {
    ask.intersects(Ask::READ | Ask::STAT)
}

fn observe(file: File, data: bool, parent: Option<HostFilesystem>) -> Result<HostPseudo, Refused> {
    let metadata = fstat(&file).map_err(Refused::Errno)?;
    let kind = match FileType::from_raw_mode(metadata.st_mode) {
        FileType::RegularFile => Kind::Regular,
        FileType::Directory => Kind::Directory,
        _ => return Err(Refused::PseudoFilesystem),
    };
    if let Some(filesystem) = parent {
        return if kind == Kind::Directory {
            Ok(HostPseudo::Parent(filesystem))
        } else {
            Err(Refused::PseudoFilesystem)
        };
    }
    let meta = Meta {
        mode: (metadata.st_mode & 0o7777) as u16,
        uid: metadata.st_uid,
        gid: metadata.st_gid,
    };
    let digest = (data && kind == Kind::Regular)
        .then(|| read_digest(file))
        .transpose()?;
    Ok(HostPseudo::Present { kind, meta, digest })
}

fn read_digest(source: impl Read) -> Result<Digest, Refused> {
    let mut bytes = Vec::new();
    source
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| {
            Errno::from_io_error(&why).map_or(Refused::PseudoFilesystem, Refused::Errno)
        })?;
    if bytes.len() as u64 > LIMIT {
        return Err(Refused::PseudoTooLarge);
    }
    Ok(Digest::of(&bytes))
}

#[cfg(test)]
mod tests;
