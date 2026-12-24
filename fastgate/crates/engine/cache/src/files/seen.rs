//! What one look at one path finds.

use super::Stop;
use super::stamp::{Stamp, Time, refused, sealed, unreadable};
use crate::outputs::excluded;
use fastgate_base::forbidden;
use fastgate_base::fs::file::denied;
use fastgate_base::fs::regular;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    /// Counts by its text, and by the content of the file it leads to.
    Link,
    /// A tracked credential file that Git says is unmodified. It counts by its blob ID.
    Blob,
    /// A credential file that counts by its size and time, because fastgate never opens one.
    Private,
    /// A tracked path with no file on disk.
    Absent,
}

impl Kind {
    pub(super) const ALL: [Self; 5] = {
        use Kind::*;
        [File, Link, Blob, Private, Absent]
    };
}

/// What one look at a listed path found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Seen {
    pub(super) kind: Kind,
    pub(super) executable: bool,
    pub(super) digest: [u8; 32],
    pub(super) stamp: Option<Stamp>,
    /// The file that a link leads to.
    pub(super) behind: Option<Stamp>,
    /// The stamps were old enough to vouch for `digest`.
    pub(super) quiet: bool,
    /// A credential file was read by its size and time alone.
    pub(super) unopened: bool,
}

impl Seen {
    pub(super) const ABSENT: Self = Self {
        kind: Kind::Absent,
        executable: false,
        digest: [0; 32],
        stamp: None,
        behind: None,
        quiet: true,
        unopened: false,
    };

    /// The same for a file that holds no credentials, only too many bytes to read.
    pub(super) fn opened(self) -> Self {
        Self {
            kind: Kind::File,
            unopened: false,
            ..self
        }
    }

    /// Stands for the content and the kind together.
    pub(super) fn sealed(&self) -> [u8; 32] {
        let state = [self.kind as u8, u8::from(self.executable)];
        sealed(&[&state, &self.digest])
    }

    pub(super) fn newest(&self) -> Option<Time> {
        let stamps = [self.stamp, self.behind].into_iter().flatten();
        stamps.map(|stamp| stamp.newest()).max()
    }

    /// The stamps as numbers: the path's own, and those of the file behind a link.
    pub(super) fn revision(&self) -> Vec<[u64; 8]> {
        let stamps = [self.stamp, self.behind].into_iter().flatten();
        stamps.map(|stamp| stamp.numbers()).collect()
    }

    /// Neither the content nor the revision moved between two looks.
    pub(super) fn same(&self, other: &Self) -> bool {
        (self.kind, self.digest, self.stamp, self.behind)
            == (other.kind, other.digest, other.stamp, other.behind)
    }

    /// Still the truth for a path with this revision.
    fn vouches(&self, kind: Kind, stamp: &Stamp, behind: Option<&Stamp>) -> bool {
        self.quiet
            && self.kind == kind
            && self.stamp.as_ref() == Some(stamp)
            && self.behind.as_ref() == behind
    }
}

/// How one pass over the files looks.
pub(super) struct Look {
    #[cfg(test)]
    pub(super) hashed: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) root: PathBuf,
    /// Names that the config takes out of the key.
    pub(super) exclude: fastgate_workspace::config::FastIgnore,
    pub(super) quiet: Time,
    pub(super) until: Instant,
    /// What the ignored walks of this look's moment share, for a look that walks them.
    pub(super) observed: Option<std::sync::Arc<super::ignored::Observation>>,
    /// A look that a later one confirms, which may take the listing a reader before it made.
    pub(super) first: bool,
}

impl Look {
    /// The path as it is now. `hint` saves reading a file whose revision did not move.
    pub(super) fn at(&self, path: &str, hint: Option<&Seen>) -> Result<Seen, Stop> {
        let full = self.root.join(path);
        for _ in 0..3 {
            let found = Stamp::at(&full).map_err(|why| unreadable(path, &why))?;
            let Some((meta, stamp)) = found else {
                return Ok(Seen::ABSENT);
            };
            if meta.is_symlink() {
                return self.link(path, &full, stamp, hint);
            }
            if meta.is_dir() {
                return Ok(Seen::ABSENT);
            }
            if !meta.is_file() {
                return Err(refused(path, "is no file, link or folder"));
            }
            if forbidden(Path::new(path)) {
                return Ok(self.seen(Kind::Private, stamp, stamp.unopened()));
            }
            if let Some(hint) = hint.filter(|hint| hint.vouches(Kind::File, &stamp, None)) {
                return Ok(*hint);
            }
            match self.read(path, &full, &stamp)? {
                Bytes::Hashed(digest) => return Ok(self.seen(Kind::File, stamp, digest)),
                Bytes::Denied => return Ok(self.private(stamp, None)),
                Bytes::Moved => {}
            }
        }
        Err(refused(path, "kept changing while it was read"))
    }

    fn seen(&self, kind: Kind, stamp: Stamp, digest: [u8; 32]) -> Seen {
        Seen {
            kind,
            executable: stamp.executable(),
            digest,
            stamp: Some(stamp),
            behind: None,
            quiet: stamp.quiet(self.quiet),
            unopened: kind == Kind::Private,
        }
    }

    /// A tracked credential file. Its `stamp` was taken before Git said whether the file is the
    /// blob of its index, so an edit after that answer shows as another revision.
    pub(super) fn private(&self, stamp: Stamp, blob: Option<&str>) -> Seen {
        match blob {
            Some(blob) => self.seen(Kind::Blob, stamp, blob_digest(blob)),
            None => self.seen(Kind::Private, stamp, stamp.unopened()),
        }
    }

    /// A link counts by its text. A file behind it is an input too, wherever it lives, so its
    /// content counts with the link.
    fn link(
        &self,
        path: &str,
        full: &Path,
        stamp: Stamp,
        hint: Option<&Seen>,
    ) -> Result<Seen, Stop> {
        let text = fs::read_link(full).map_err(|why| unreadable(path, &why))?;
        let behind = match Stamp::behind(full) {
            Err(why) if circle(&why) => None,
            behind => behind.map_err(|why| unreadable(path, &why))?,
        };
        let mut seen = self.seen(Kind::Link, stamp, [0; 32]);
        let (what, content) = match behind {
            None => ("nothing", [0; 32]),
            Some((meta, _)) if meta.is_dir() => {
                let real = resolved(path, full)?;
                if !real.starts_with(&self.root) {
                    return Err(refused(path, "is a link to a folder outside the checkout"));
                }
                ("folder", [0; 32])
            }
            Some((meta, behind)) if meta.is_file() => {
                seen.behind = Some(behind);
                seen.quiet &= behind.quiet(self.quiet);
                seen.executable = behind.executable();
                let vouched = |hint: &&Seen| hint.vouches(Kind::Link, &stamp, Some(&behind));
                if let Some(hint) = hint.filter(vouched) {
                    return Ok(*hint);
                }
                let (what, content) = self.destination(path, full, &behind)?;
                seen.unopened = what == "unopened";
                (what, content)
            }
            Some(_) => ("device", [0; 32]),
        };
        seen.digest = sealed(&[
            text.as_os_str().as_encoded_bytes(),
            what.as_bytes(),
            &content,
        ]);
        Ok(seen)
    }

    /// What stands for the file that a link leads to.
    fn destination(
        &self,
        path: &str,
        full: &Path,
        behind: &Stamp,
    ) -> Result<(&'static str, [u8; 32]), Stop> {
        let real = resolved(path, full)?;
        if forbidden(Path::new(path)) || forbidden(&real) {
            return Ok(match excluded(&self.exclude, &real) {
                true => ("lifted", [0; 32]),
                false => ("unopened", behind.unopened()),
            });
        }
        match self.read(path, &real, behind)? {
            Bytes::Hashed(content) => Ok(("file", content)),
            Bytes::Denied => Ok(("unopened", behind.unopened())),
            Bytes::Moved => Err(refused(
                path,
                "leads to a file that changed while it was read",
            )),
        }
    }

    /// The digest of the file's bytes, when they were those of `stamp` from the first to the last.
    fn read(&self, path: &str, full: &Path, stamp: &Stamp) -> Result<Bytes, Stop> {
        let mut file = match regular::open(full) {
            Ok(Some(file)) => file,
            Ok(None) | Err(regular::Refused::NotRegular(_)) => return Ok(Bytes::Moved),
            Err(regular::Refused::Failed(why)) if denied(&why) => return Ok(Bytes::Denied),
            Err(regular::Refused::Failed(why)) => return Err(unreadable(path, &why)),
            Err(regular::Refused::TooLong) => return Err(refused(path, "is too long")),
        };
        let failed = |why: io::Error| unreadable(path, &why);
        if Stamp::of(&file).map_err(failed)? != *stamp {
            return Ok(Bytes::Moved);
        }
        let mut hash = Sha256::new();
        // One byte more than the file holds, so one read sees its end.
        let room = usize::try_from(stamp.size).map_or(usize::MAX, |size| size.saturating_add(1));
        let mut buffer = vec![0; room.min(1 << 17)];
        loop {
            if Instant::now() >= self.until {
                return Err(Stop::Late);
            }
            match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => hash.update(&buffer[..count]),
                Err(why) if why.kind() == io::ErrorKind::Interrupted => {}
                Err(why) => return Err(failed(why)),
            }
        }
        #[cfg(test)]
        {
            self.hashed
                .fetch_add(stamp.size, std::sync::atomic::Ordering::Relaxed);
            super::tests::after_read();
        }
        if Stamp::of(&file).map_err(failed)? != *stamp {
            return Ok(Bytes::Moved);
        }
        Ok(Bytes::Hashed(hash.finalize().into()))
    }
}

/// What one read of a file found.
enum Bytes {
    Hashed([u8; 32]),
    /// The system lets this user not open it, so it counts as a file that is never opened.
    Denied,
    /// It is not the file that was looked at before.
    Moved,
}

/// Whether a link leads back to itself, and so to nothing.
fn circle(why: &io::Error) -> bool {
    #[cfg(unix)]
    let code = rustix::io::Errno::LOOP.raw_os_error();
    #[cfg(windows)]
    let code = 1921; // ERROR_CANT_RESOLVE_FILENAME
    why.raw_os_error() == Some(code)
}

fn blob_digest(blob: &str) -> [u8; 32] {
    sealed(&[b"blob", blob.as_bytes()])
}

fn resolved(path: &str, full: &Path) -> Result<PathBuf, Stop> {
    fastgate_base::path::canonical(full).map_err(|why| unreadable(path, &why))
}
