use crate::bounded_io;
use rustix::fd::AsFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const READ_DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const WITHIN: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_MAGICLINKS);

pub(super) fn matched_digest(
    staging: PathBuf,
    protected: PathBuf,
    logical: PathBuf,
    bytes: u64,
) -> io::Result<Option<[u8; 32]>> {
    let deadline = Instant::now() + bounded_io::remaining(Duration::from_secs(2));
    bounded_io::within(Some(deadline), || {
        bounded_io::with_deadline(move || {
            let staged = hash_root(&staging, &logical, bytes, deadline)?;
            let sealed = hash_root(&protected, &logical, bytes, deadline)?;
            Ok((staged == sealed).then_some(sealed))
        })
    })
}

pub(super) fn published_digest(
    path: PathBuf,
    logical: PathBuf,
    bytes: u64,
) -> io::Result<[u8; 32]> {
    let deadline = Instant::now() + bounded_io::remaining(Duration::from_secs(2));
    bounded_io::within(Some(deadline), || {
        bounded_io::with_deadline(move || hash_root(&path, &logical, bytes, deadline))
    })
}

fn hash_root(root: &Path, logical: &Path, bytes: u64, end: Instant) -> io::Result<[u8; 32]> {
    let root = fs::openat2(
        fs::CWD,
        root,
        READ_DIR,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    let path = fs::openat2(&root, logical, READ_DIR, Mode::empty(), WITHIN)?;
    let mut cursor = HashTree {
        remaining: bytes,
        entries: 1_000_000,
        end,
        hash: Sha256::new(),
    };
    cursor.directory(path, 0)?;
    Ok(cursor.hash.finalize().into())
}

struct HashTree {
    remaining: u64,
    entries: usize,
    end: Instant,
    hash: Sha256,
}

impl HashTree {
    fn tick(&self) -> io::Result<()> {
        if Instant::now() >= self.end {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "shared output verification elapsed",
            ));
        }
        Ok(())
    }

    fn part(&mut self, bytes: &[u8]) {
        self.hash.update((bytes.len() as u64).to_be_bytes());
        self.hash.update(bytes);
    }

    fn directory(&mut self, dir: impl AsFd, depth: usize) -> io::Result<()> {
        if depth > 128 {
            return Err(io::Error::other(
                "shared output is too deeply nested to verify",
            ));
        }
        let mut names = Vec::new();
        for entry in Dir::read_from(dir.as_fd())? {
            self.tick()?;
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            if matches!(name, b".git" | b".cswap" | b".env") || name.starts_with(b".env.") {
                return Err(io::Error::other(
                    "private data is outside the shared output contract",
                ));
            }
            self.entries = self
                .entries
                .checked_sub(1)
                .ok_or_else(|| io::Error::other("shared output has too many entries to verify"))?;
            names.push(OsString::from_vec(name.to_vec()));
        }
        names.sort_unstable();
        self.hash.update((names.len() as u64).to_be_bytes());
        for name in names {
            self.part(name.as_encoded_bytes());
            self.entry(dir.as_fd(), &name, depth)?;
        }
        Ok(())
    }

    fn entry(&mut self, dir: impl AsFd, name: &std::ffi::OsStr, depth: usize) -> io::Result<()> {
        self.tick()?;
        let node = fs::openat2(
            &dir,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            WITHIN,
        )?;
        let stat = fs::fstat(&node)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => {
                self.hash.update(b"d");
                let fd = fs::openat(&node, c".", READ_DIR, Mode::empty())?;
                self.directory(fd, depth + 1)
            }
            FileType::RegularFile => {
                let fd = fs::openat2(
                    &dir,
                    name,
                    OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                    WITHIN,
                )?;
                let current = fs::fstat(&fd)?;
                if current.st_ino != stat.st_ino
                    || current.st_dev != stat.st_dev
                    || current.st_size != stat.st_size
                {
                    return Err(io::Error::other(
                        "a shared output file changed during verification",
                    ));
                }
                self.hash.update(if stat.st_mode & 0o111 == 0 {
                    b"f"
                } else {
                    b"x"
                });
                self.file(
                    File::from(fd),
                    u64::try_from(stat.st_size).map_err(io::Error::other)?,
                )
            }
            FileType::Symlink => {
                self.hash.update(b"l");
                let target = fs::readlinkat(&node, c"", Vec::new())?;
                self.part(target.to_bytes());
                Ok(())
            }
            _ => Err(io::Error::other(
                "an unsupported entry cannot be published as shared output",
            )),
        }
    }

    fn file(&mut self, mut file: File, len: u64) -> io::Result<()> {
        self.remaining = self.remaining.checked_sub(len).ok_or_else(|| {
            io::Error::other("shared output content exceeds the verification budget")
        })?;
        self.hash.update(len.to_be_bytes());
        let mut read = 0u64;
        let mut buffer = [0; 8192];
        while read < len {
            self.tick()?;
            let take =
                usize::try_from((len - read).min(buffer.len() as u64)).expect("buffer count");
            let count = file.read(&mut buffer[..take])?;
            if count == 0 {
                return Err(io::Error::other("a shared output file changed length"));
            }
            self.hash.update(&buffer[..count]);
            read += count as u64;
        }
        Ok(())
    }
}
