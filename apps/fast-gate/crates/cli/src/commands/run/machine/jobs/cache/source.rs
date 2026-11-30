//! Snapshot the working bytes allowed in a result-cache source publication.

use fast_gate_cache::{Input, InputKind, Unkeyable};
use fast_gate_process::sandbox::launch::{MountPolicy, OrdinaryExecutable};
use fast_gate_queue::lanes::capture::{self, FileRevision};
use fast_gate_queue::lanes::{RootIdentity, Snapshot, Source};
use rustix::{
    fd::{AsFd, BorrowedFd, OwnedFd},
    fs::{self as unix, Mode, OFlags, ResolveFlags, Stat},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::fd::AsRawFd,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) struct Files {
    root: PathBuf,
    dir: OwnedFd,
    files: Vec<FileInput>,
    modes: BTreeMap<PathBuf, u16>,
    mount: MountPolicy,
}

const INSIDE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

struct FileInput {
    path: PathBuf,
    stat: Stat,
    bytes: Vec<u8>,
    revision: FileRevision,
}

impl Files {
    pub(crate) fn old_enough(&self, now: SystemTime) -> bool {
        self.files.iter().all(|file| {
            u64::try_from(file.stat.st_ctime)
                .ok()
                .and_then(|secs| {
                    UNIX_EPOCH.checked_add(Duration::new(secs, file.stat.st_ctime_nsec as u32))
                })
                .and_then(|changed| now.duration_since(changed).ok())
                .is_some_and(|age| age >= Duration::from_secs(2))
        })
    }

    pub(crate) fn read(root: &Path, limit: u64, until: Instant) -> Result<Self, Unkeyable> {
        let root = root.to_owned();
        fast_gate_observe::probe::within(until, move || Self::capture(&root, limit, until))
            .map_err(|_| {
                Unkeyable("working source could not be captured before the deadline".into())
            })?
    }

    fn capture(root: &Path, mut left: u64, until: Instant) -> Result<Self, Unkeyable> {
        let repo = fast_gate_git::Repo::open(root).map_err(|_| invalid_source())?;
        let names = repo.file_candidates().map_err(|_| invalid_source())?;
        let dir = open_root(root)?;
        let mount = MountPolicy::read(&dir).map_err(|_| invalid_source())?;
        if !mount.can_execute() {
            return Err(invalid_source());
        }
        let mut files = Vec::with_capacity(names.len());
        for path in &names {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            let file = FileInput::open(&dir, Path::new(path), left)?;
            left -= file.bytes.len() as u64;
            files.push(file);
        }
        let modes = directory_modes(&dir, &files, until)?;
        let captured = Self {
            root: root.to_owned(),
            dir,
            files,
            modes,
            mount,
        };
        captured.recheck(until)?;
        Ok(captured)
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn executable(&self, path: &Path) -> Result<OrdinaryExecutable, Unkeyable> {
        let file = self
            .files
            .iter()
            .find(|file| file.path == path)
            .ok_or_else(invalid_source)?;
        file.revision
            .recheck(&self.dir, path)
            .map_err(|_| invalid_source())?;
        let executable =
            OrdinaryExecutable::pin(&self.root.join(path)).map_err(|_| invalid_source())?;
        let actual = unix::fstat(&executable).map_err(|_| invalid_source())?;
        let mount_id = |fd| {
            RootIdentity::read(fd)
                .map(|identity| identity.mount)
                .map_err(|_| invalid_source())
        };
        if digest_revision(&actual) != digest_revision(&file.stat)
            || self.mount != executable.policy()
            || mount_id(self.dir.as_fd())? != mount_id(executable.as_fd())?
        {
            return Err(invalid_source());
        }
        Ok(executable)
    }

    pub(super) fn recheck(&self, until: Instant) -> Result<(), Unkeyable> {
        self.recheck_inventory()?;
        self.recheck_pinned(&[], until)
    }

    pub(super) fn recheck_inventory(&self) -> Result<(), Unkeyable> {
        let repo = fast_gate_git::Repo::open(&self.root).map_err(|_| invalid_source())?;
        let names = repo.file_candidates().map_err(|_| invalid_source())?;
        if !names
            .iter()
            .map(Path::new)
            .eq(self.files.iter().map(|file| file.path.as_path()))
        {
            return Err(invalid_source());
        }
        Ok(())
    }

    pub(super) fn recheck_pinned(
        &self,
        absent: &[PathBuf],
        until: Instant,
    ) -> Result<(), Unkeyable> {
        let named = open_root(&self.root)?;
        self.recheck_root(&named)?;
        for file in &self.files {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            file.revision
                .recheck(&named, &file.path)
                .map_err(|_| invalid_source())?;
        }
        for path in absent {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            if !missing_at(&named, path) {
                return Err(Unkeyable(
                    "an input recorded as absent is now visible or could not be checked".into(),
                ));
            }
        }
        self.recheck_root(&open_root(&self.root)?)
    }

    pub(super) fn credit_revision(
        &self,
        absent: &[PathBuf],
        until: Instant,
    ) -> Result<[u8; 32], Unkeyable> {
        self.recheck_pinned(absent, until)?;
        let mut result = Sha256::new();
        for file in &self.files {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            let live =
                capture::regular(
                    &self.dir,
                    &file.path,
                    file.bytes.len() as u64,
                    |_, _| Ok(()),
                )
                .map_err(|_| invalid_source())?;
            file.revision
                .recheck(&self.dir, &file.path)
                .map_err(|_| invalid_source())?;
            if live.bytes != file.bytes {
                return Err(invalid_source());
            }
        }
        for path in absent {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            if !missing_at(&self.dir, path) {
                return Err(invalid_source());
            }
            for parent in path.ancestors().skip(1) {
                let parent = if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                };
                match open_name(&self.dir, parent).and_then(unix::fstat) {
                    Ok(stat) => hash_revision(&mut result, &stat),
                    Err(rustix::io::Errno::NOENT) => result.update(b"absent ancestor"),
                    Err(_) => return Err(invalid_source()),
                }
            }
        }
        self.recheck_root(&open_root(&self.root)?)?;
        Ok(result.finalize().into())
    }

    fn recheck_root(&self, root: &OwnedFd) -> Result<(), Unkeyable> {
        let identity = |fd| RootIdentity::read(fd).map_err(|_| invalid_source());
        if identity(root)? != identity(&self.dir)? {
            return Err(invalid_source());
        }
        if MountPolicy::read(root).map_err(|_| invalid_source())? != self.mount {
            return Err(Unkeyable(
                "the checkout mount flags changed before credit".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> Result<Snapshot<'_>, Unkeyable> {
        let snapshot = Snapshot::new(self.files.iter().map(|file| {
            (
                file.path.clone(),
                Source::FileMode {
                    bytes: &file.bytes,
                    mode: file.stat.st_mode & 0o7777,
                },
            )
        }))
        .map_err(|_| invalid_source())?;
        snapshot
            .with_directory_modes(
                self.modes[Path::new(".")],
                self.modes
                    .iter()
                    .filter(|(path, _)| path.as_path() != Path::new("."))
                    .map(|(path, mode)| (path.clone(), *mode)),
            )
            .map_err(|_| invalid_source())
    }

    pub(crate) fn inputs(&self, program: &Path) -> Result<BTreeSet<Input>, Unkeyable> {
        if !self
            .files
            .iter()
            .any(|file| file.path == program && file.stat.st_mode & 0o111 != 0)
        {
            return Err(Unkeyable(
                "the command is not an inventoried executable".into(),
            ));
        }
        Ok(self
            .files
            .iter()
            .map(|file| Input {
                path: file.path.clone(),
                kind: InputKind::Content,
            })
            .chain([
                Input {
                    path: ".".into(),
                    kind: InputKind::WorkingDirectory,
                },
                Input {
                    path: program.to_owned(),
                    kind: InputKind::Executable,
                },
            ])
            .collect())
    }

    pub(super) fn verify_modes(&self, provider: &Path, until: Instant) -> Result<(), Unkeyable> {
        self.mount
            .verify_projection(open_root(provider)?)
            .map_err(|_| invalid_source())?;
        let mut checked = BTreeSet::new();
        for path in self.files.iter().flat_map(|file| file.path.ancestors()) {
            if !checked.insert(path) {
                continue;
            }
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            let relative = if path.as_os_str().is_empty() {
                Path::new(".")
            } else {
                path
            };
            let source = self.stat(relative)?;
            let mirror =
                std::fs::symlink_metadata(provider.join(relative)).map_err(|_| invalid_source())?;
            if (source.st_mode, source.st_uid, source.st_gid)
                != (mirror.mode(), mirror.uid(), mirror.gid())
            {
                return Err(invalid_source());
            }
        }
        Ok(())
    }

    pub(super) fn verify_trace(
        &self,
        inputs: BTreeSet<fast_gate_observe::Input>,
        until: Instant,
    ) -> Result<(), Unkeyable> {
        use fast_gate_observe::{InputKind, InputSource, Presence};
        self.recheck(until)?;
        for input in inputs {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            if input.source != InputSource::Project {
                return Err(invalid_source());
            }
            match input.presence {
                Presence::Missing if self.missing(&input.path) => {}
                Presence::Present
                    if matches!(
                        input.kind,
                        InputKind::Content | InputKind::Executable | InputKind::WorkingDirectory
                    ) => {}
                _ => return Err(invalid_source()),
            }
        }
        Ok(())
    }

    fn missing(&self, path: &Path) -> bool {
        missing_at(&self.dir, path)
    }

    fn stat(&self, path: &Path) -> Result<Stat, Unkeyable> {
        self.open_name(path)
            .and_then(unix::fstat)
            .map_err(|_| invalid_source())
    }

    fn open_name(&self, path: &Path) -> rustix::io::Result<OwnedFd> {
        open_name(&self.dir, path)
    }
}

pub(super) fn digest_revision(stat: &Stat) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash_revision(&mut hash, stat);
    hash.finalize().into()
}

pub(super) fn hash_revision(hash: &mut Sha256, stat: &Stat) {
    hash.update(stat.st_dev.to_le_bytes());
    hash.update(stat.st_ino.to_le_bytes());
    hash.update(stat.st_size.to_le_bytes());
    hash.update(stat.st_ctime.to_le_bytes());
    hash.update(stat.st_ctime_nsec.to_le_bytes());
}

fn open_name(dir: &OwnedFd, path: &Path) -> rustix::io::Result<OwnedFd> {
    unix::openat2(
        dir,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        INSIDE,
    )
}

fn missing_at(dir: &OwnedFd, path: &Path) -> bool {
    !fast_gate_observe::forbidden(path)
        && matches!(open_name(dir, path), Err(rustix::io::Errno::NOENT))
}

fn directory_modes(
    dir: &OwnedFd,
    files: &[FileInput],
    until: Instant,
) -> Result<BTreeMap<PathBuf, u16>, Unkeyable> {
    let mut directories = BTreeSet::from([Path::new(".")]);
    directories.extend(
        files
            .iter()
            .flat_map(|file| file.path.ancestors().skip(1))
            .filter(|p| !p.as_os_str().is_empty()),
    );
    directories
        .into_iter()
        .map(|path| {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            let fd = unix::openat2(
                dir,
                path,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                INSIDE,
            )
            .map_err(|_| invalid_source())?;
            let stat = unix::fstat(fd).map_err(|_| invalid_source())?;
            Ok((path.to_owned(), (stat.st_mode & 0o7777) as u16))
        })
        .collect()
}

fn open_root(root: &Path) -> Result<OwnedFd, Unkeyable> {
    unix::openat2(
        unix::CWD,
        root,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|_| invalid_source())
}

impl FileInput {
    fn open(dir: impl rustix::fd::AsFd, path: &Path, limit: u64) -> Result<Self, Unkeyable> {
        let captured = capture::regular(dir, path, limit, ordinary_executable).map_err(|err| {
            if err.raw_os_error() == Some(rustix::io::Errno::FBIG.raw_os_error()) {
                Unkeyable("the working source exceeds its funded capture".into())
            } else {
                invalid_source()
            }
        })?;
        Ok(Self {
            path: path.to_owned(),
            stat: captured.stat,
            bytes: captured.bytes,
            revision: captured.revision,
        })
    }
}

fn ordinary_executable(fd: BorrowedFd<'_>, stat: &Stat) -> std::io::Result<()> {
    if stat.st_mode & 0o111 == 0 {
        return Ok(());
    }
    if stat.st_mode & 0o6000 == 0
        && matches!(
            unix::getxattr_query(
                format!("/proc/self/fd/{}", fd.as_raw_fd()),
                c"security.capability"
            ),
            Err(rustix::io::Errno::NODATA | rustix::io::Errno::OPNOTSUPP)
        )
    {
        return Ok(());
    }
    Err(std::io::Error::other(
        "the checkout has an executable with unverified privileges",
    ))
}

fn invalid_source() -> Unkeyable {
    Unkeyable("the current checkout could not be verified for the protected view".into())
}
