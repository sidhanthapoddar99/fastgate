//! Snapshot the working bytes allowed in a result-cache source publication.

use fast_gate_cache::{Input, InputKind, Unkeyable};
use fast_gate_queue::lanes::{Snapshot, Source};
use rustix::fs::{self as unix, Mode, OFlags, ResolveFlags, Stat};
use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const INSIDE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

pub(crate) struct Files(Vec<FileInput>);

struct FileInput {
    path: PathBuf,
    stat: Stat,
    bytes: Vec<u8>,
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
            let now = FileInput::open_fd(&dir, &file.path)?;
            if changed(
                &file.stat,
                &unix::fstat(&now).map_err(|_| invalid_source())?,
            ) {
                return Err(invalid_source());
            }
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
    fn open_fd(dir: impl rustix::fd::AsFd, path: &Path) -> Result<File, Unkeyable> {
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
            || fast_gate_observe::forbidden(path)
        {
            return Err(invalid_source());
        }
        unix::openat2(
            dir,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            INSIDE,
        )
        .map(File::from)
        .map_err(|_| invalid_source())
    }

    fn open(dir: impl rustix::fd::AsFd, path: &Path, limit: u64) -> Result<Self, Unkeyable> {
        let reader = Self::open_fd(dir, path)?;
        let stat = unix::fstat(&reader).map_err(|_| invalid_source())?;
        if unix::FileType::from_raw_mode(stat.st_mode) != unix::FileType::RegularFile {
            return Err(invalid_source());
        }
        let size = u64::try_from(stat.st_size).map_err(|_| invalid_source())?;
        if size > limit {
            return Err(Unkeyable(
                "the working source exceeds its funded capture".into(),
            ));
        }
        let mut bytes = Vec::new();
        (&reader)
            .take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid_source())?;
        let after = unix::fstat(&reader).map_err(|_| invalid_source())?;
        if bytes.len() as u64 != size || changed(&stat, &after) {
            return Err(invalid_source());
        }
        Ok(Self {
            path: path.to_owned(),
            stat,
            bytes,
        })
    }
}

fn changed(before: &Stat, after: &Stat) -> bool {
    let revision = |st: &Stat| {
        (
            st.st_dev,
            st.st_ino,
            st.st_mode,
            st.st_size,
            st.st_mtime,
            st.st_mtime_nsec,
            st.st_ctime,
            st.st_ctime_nsec,
        )
    };
    revision(before) != revision(after)
}

fn invalid_source() -> Unkeyable {
    Unkeyable("the current tracked source could not be verified for the protected view".into())
}
