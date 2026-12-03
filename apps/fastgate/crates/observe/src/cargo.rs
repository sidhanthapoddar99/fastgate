//! The exact Cargo-home files used for locking and the SQLite last-use tracker.

use rustix::fd::AsFd;
use rustix::fs::{CWD, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};

pub(crate) const NAMES: [&str; 6] = [
    ".package-cache",
    ".package-cache-mutate",
    ".global-cache",
    ".global-cache-journal",
    ".global-cache-wal",
    ".global-cache-shm",
];

const LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);
const PATH: OFlags = OFlags::PATH.union(OFlags::CLOEXEC);

/// A before-launch observation of the pinned Cargo program and its selected home.
#[derive(Clone)]
pub struct CargoBookkeeping {
    home: PathBuf,
    lockfile: Option<PathBuf>,
    scratch: Vec<PathBuf>,
    pub(crate) cargo: PathBuf,
    pub(crate) clippy: PathBuf,
    pub(crate) helper: PathBuf,
    directory: Identity,
    cargo_image: Image,
    clippy_image: Option<Image>,
    files: [Option<Identity>; NAMES.len()],
}

impl CargoBookkeeping {
    /// Callers supply the executable from the pinned Cargo installation, never a launcher.
    /// The observer independently pins both paths and refuses linked bookkeeping files.
    pub fn capture(home: PathBuf, program: PathBuf) -> io::Result<Self> {
        let home = direct(home)?;
        let cargo = direct(program)?;
        let clippy = cargo.with_file_name("cargo-clippy");
        let clippy_image = match image(&clippy, true) {
            Ok(image) => Some(image),
            Err(why) if why.kind() == io::ErrorKind::NotFound => None,
            Err(why) => return Err(why),
        };
        let root = directory(&home)?;
        let state = Self {
            directory: fstat(&root)?.into(),
            cargo_image: image(&cargo, true)?,
            clippy_image,
            files: files(&root)?,
            home,
            lockfile: None,
            scratch: Vec::new(),
            cargo,
            clippy,
            helper: std::env::current_exe()?,
        };
        Ok(state)
    }

    /// Add the workspace learned from pinned Cargo metadata and the build directories selected
    /// by this launch. An unverifiable path is never authorized for a filesystem question.
    pub fn with_filesystem_paths(mut self, workspace: Option<&Path>, scratch: &[PathBuf]) -> Self {
        self.lockfile = workspace.and_then(|root| direct(root.join("Cargo.lock")).ok());
        self.scratch = scratch
            .iter()
            .filter_map(|path| direct(path.clone()).ok())
            .collect();
        self
    }

    pub(crate) fn owns_filesystem_path(&self, path: &Path) -> bool {
        path.is_absolute()
            && !path.starts_with("/proc")
            && !path.starts_with("/sys")
            && !path.components().any(|part| part == Component::ParentDir)
            && (self.lockfile.as_deref() == Some(path)
                || path.starts_with(&self.home)
                || self.scratch.iter().any(|root| path.starts_with(root)))
    }

    pub(crate) fn index(&self, path: &Path) -> Option<usize> {
        let name = path.strip_prefix(&self.home).ok()?.to_str()?;
        NAMES.iter().position(|known| name == *known)
    }

    pub(crate) fn verify(&self, effects: &[Effect; NAMES.len()]) -> bool {
        let check = || -> io::Result<bool> {
            let root = directory(&self.home)?;
            if self.directory != fstat(&root)?.into()
                || self.cargo_image != image(&self.cargo, false)?
                || self
                    .clippy_image
                    .is_some_and(|stamp| image(&self.clippy, false).ok() != Some(stamp))
            {
                return Ok(false);
            }
            let live = files(&root)?;
            Ok(effects
                .iter()
                .enumerate()
                .all(|(index, effect)| effect.proved(self.files[index], live[index])))
        };
        check().unwrap_or(false)
    }

    pub(crate) fn has_clippy(&self) -> bool {
        self.clippy_image.is_some()
    }
}

/// What became of one allowed name. An unmatched disappearance cannot prove an open's kind.
#[derive(Clone, Copy, Default)]
pub(crate) struct Effect {
    pub(crate) present: bool,
    pub(crate) created: bool,
    pub(crate) removed: bool,
}

impl Effect {
    fn proved(self, before: Option<Identity>, after: Option<Identity>) -> bool {
        if !self.present && !self.removed {
            return true;
        }
        match (before, after) {
            (Some(a), Some(b)) => a == b && !self.removed,
            (None, Some(_)) => self.created && !self.removed,
            (before, None) => self.removed && (before.is_some() || self.created),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity(u64, u64);

impl From<Stat> for Identity {
    fn from(stat: Stat) -> Self {
        Self(stat.st_dev, stat.st_ino)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Image {
    inode: Identity,
    changed: (i64, u64),
}

fn direct(path: PathBuf) -> io::Result<PathBuf> {
    if !path.is_absolute()
        || path == Path::new("/")
        || crate::forbidden(&path)
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err(invalid());
    }
    Ok(path.components().collect())
}

fn directory(path: &Path) -> io::Result<OwnedFd> {
    Ok(openat2(
        CWD,
        path,
        PATH | OFlags::DIRECTORY,
        Mode::empty(),
        LINKS,
    )?)
}

fn image(path: &Path, check_header: bool) -> io::Result<Image> {
    let stat = |fd| -> io::Result<_> {
        let stat = fstat(fd)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(invalid());
        }
        let changed = (stat.st_ctime, stat.st_ctime_nsec);
        Ok(Image {
            inode: stat.into(),
            changed,
        })
    };
    let opened = openat2(CWD, path, PATH, Mode::empty(), LINKS)?;
    let observed = stat(opened.as_fd())?;
    if check_header {
        let file = openat2(
            CWD,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            LINKS,
        )?;
        if stat(file.as_fd())? != observed {
            return Err(invalid());
        }
        let mut prefix = [0; 4];
        File::from(file).read_exact(&mut prefix)?;
        if prefix != *b"\x7fELF" {
            return Err(invalid());
        }
    }
    Ok(observed)
}

fn files(root: impl AsFd) -> io::Result<[Option<Identity>; NAMES.len()]> {
    let mut found = [None; NAMES.len()];
    for (slot, name) in found.iter_mut().zip(NAMES) {
        let stat = match openat2(
            &root,
            name,
            PATH,
            Mode::empty(),
            LINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
        ) {
            Ok(file) => fstat(file)?,
            Err(Errno::NOENT) => continue,
            Err(error) => return Err(error.into()),
        };
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
            return Err(invalid());
        }
        *slot = Some(stat.into());
    }
    Ok(found)
}

fn invalid() -> io::Error {
    io::Error::other("Cargo bookkeeping identity could not be verified")
}
