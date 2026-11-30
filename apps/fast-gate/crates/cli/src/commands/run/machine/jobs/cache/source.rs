//! Snapshot the working bytes allowed in a result-cache source publication.

use fast_gate_cache::{Input, InputKind, Unkeyable};
use fast_gate_queue::lanes::capture::{self, FileRevision};
use fast_gate_queue::lanes::{Snapshot, Source};
use rustix::fs::{self as unix, Mode, OFlags, ResolveFlags, Stat};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) struct Files(Vec<FileInput>);

struct FileInput {
    path: PathBuf,
    stat: Stat,
    bytes: Vec<u8>,
    revision: FileRevision,
}

impl Files {
    pub(crate) fn old_enough(&self, now: SystemTime) -> bool {
        self.0.iter().all(|file| {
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
        let names = repo.tracked().map_err(|_| invalid_source())?;
        let dir = unix::openat2(
            unix::CWD,
            root,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|_| invalid_source())?;
        let mut files = Vec::with_capacity(names.len());
        for path in &names {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            let file = FileInput::open(&dir, Path::new(path), left)?;
            left -= file.bytes.len() as u64;
            files.push(file);
        }
        if repo.tracked().map_err(|_| invalid_source())? != names {
            return Err(invalid_source());
        }
        for file in &files {
            fast_gate_observe::probe::remaining(until).map_err(|_| invalid_source())?;
            file.revision
                .recheck(&dir, &file.path)
                .map_err(|_| invalid_source())?;
        }
        let found = unix::statat(unix::CWD, root, unix::AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| invalid_source())?;
        let opened = unix::fstat(&dir).map_err(|_| invalid_source())?;
        if (found.st_dev, found.st_ino) != (opened.st_dev, opened.st_ino) {
            return Err(invalid_source());
        }
        Ok(Self(files))
    }

    pub(crate) fn snapshot(&self) -> Result<Snapshot<'_>, Unkeyable> {
        Snapshot::new(self.0.iter().map(|file| {
            (
                file.path.clone(),
                Source::File {
                    bytes: &file.bytes,
                    executable: file.stat.st_mode & 0o111 != 0,
                },
            )
        }))
        .map_err(|_| invalid_source())
    }

    pub(crate) fn inputs(&self, program: &Path) -> Result<BTreeSet<Input>, Unkeyable> {
        if !self
            .0
            .iter()
            .any(|file| file.path == program && file.stat.st_mode & 0o111 != 0)
        {
            return Err(Unkeyable("the command is not a tracked executable".into()));
        }
        Ok(self
            .0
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
}

impl FileInput {
    fn open(dir: impl rustix::fd::AsFd, path: &Path, limit: u64) -> Result<Self, Unkeyable> {
        let captured = capture::regular(dir, path, limit, |_, _| Ok(())).map_err(|err| {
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

fn invalid_source() -> Unkeyable {
    Unkeyable("the current tracked source could not be verified for the protected view".into())
}
