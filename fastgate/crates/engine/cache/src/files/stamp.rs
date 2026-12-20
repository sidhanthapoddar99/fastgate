//! The revision of a path, and when its time stamps alone can vouch for its bytes.

use super::Stop;
use crate::key::feed;
use fastgate_base::fs::file;
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Two writes within one tick of the file system's clock leave the same times. So a path vouches
/// for its content only once its times are older than this, as Git treats a file that is as new as
/// its index. Two seconds cover the coarsest clock, which FAT has.
const QUIET: Duration = Duration::from_secs(2);

/// Whole seconds and nanoseconds since 1970.
pub(super) type Time = (i64, i64);

/// The moment `QUIET` before `now`. A clock before 1970 makes nothing quiet.
pub(super) fn quiet_before(now: SystemTime) -> Time {
    now.checked_sub(QUIET).map_or((i64::MIN, 0), time)
}

pub(super) fn time(at: SystemTime) -> Time {
    at.duration_since(UNIX_EPOCH).map_or((i64::MIN, 0), |at| {
        (at.as_secs().cast_signed(), at.subsec_nanos().into())
    })
}

/// The revision of a path. On Unix `changed` is the inode's change time, which no program can set
/// back, so an edit that was undone still shows. Windows has no such time for std to read, so
/// `changed` is the creation time there, and an undone edit shows through the last write time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    pub(super) device: u64,
    pub(super) inode: u64,
    pub(super) size: u64,
    pub(super) mode: u32,
    pub(super) written: Time,
    pub(super) changed: Time,
}

impl Stamp {
    pub(super) fn new(meta: &Metadata, id: file::FileId) -> Self {
        let (written, changed) = times(meta);
        Self {
            device: id.device,
            inode: id.inode,
            size: meta.len(),
            mode: file::attributes(meta),
            written,
            changed,
        }
    }

    /// The entry at `path` itself, or `None` when nothing is there.
    pub(super) fn at(path: &Path) -> io::Result<Option<(Metadata, Self)>> {
        present((|| {
            let meta = fs::symlink_metadata(path)?;
            let id = file::id_with_metadata(path, &meta)?;
            Ok((meta.clone(), Self::new(&meta, id)))
        })())
    }

    /// What `path` leads to, or `None` when it leads to nothing.
    pub(super) fn behind(path: &Path) -> io::Result<Option<(Metadata, Self)>> {
        present((|| {
            let meta = fs::metadata(path)?;
            Ok((meta.clone(), Self::new(&meta, file::id_following(path)?)))
        })())
    }

    /// The revision of a resolved file or directory for an in-run comparison.
    pub(super) fn revision(path: &Path) -> Option<[u8; 32]> {
        let (_, stamp) = Self::behind(path).ok()??;
        Some(stamp.digest())
    }

    /// What says that an entry of an installed package is the same one: its file id and kind,
    /// and for a file its size and last write. The change time is left out, because an install
    /// of another project can link the same file, and a folder's times are left out, because
    /// they move with a cache written inside it.
    pub(super) fn installed(&self, folder: bool) -> [u64; 5] {
        let [device, inode, size, mode, written, written_ns, ..] = self.numbers();
        if folder {
            [device, inode, mode, 0, 0]
        } else {
            [device, inode, size, written, written_ns]
        }
    }

    pub(super) fn digest(&self) -> [u8; 32] {
        let bytes: Vec<_> = self
            .numbers()
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        sealed(&[&bytes])
    }

    /// The stamp as numbers, for the index.
    pub(super) fn numbers(&self) -> [u64; 8] {
        let (written, changed) = (self.written, self.changed);
        let times = [written.0, written.1, changed.0, changed.1].map(i64::cast_unsigned);
        let [a, b, c, d] = times;
        [
            self.device,
            self.inode,
            self.size,
            self.mode.into(),
            a,
            b,
            c,
            d,
        ]
    }

    pub(super) fn from_numbers(numbers: [u64; 8]) -> Option<Self> {
        let [device, inode, size, mode, times @ ..] = numbers;
        let [a, b, c, d] = times.map(u64::cast_signed);
        Some(Self {
            device,
            inode,
            size,
            mode: mode.try_into().ok()?,
            written: (a, b),
            changed: (c, d),
        })
    }

    pub(super) fn of(file: &File) -> io::Result<Self> {
        Ok(Self::new(&file.metadata()?, file::id_from_file(file)?))
    }

    pub(super) fn quiet(&self, before: Time) -> bool {
        self.newest() < before
    }

    pub(super) fn newest(&self) -> Time {
        self.written.max(self.changed)
    }

    pub(super) fn executable(&self) -> bool {
        cfg!(unix) && self.mode & 0o111 != 0
    }

    /// What stands for a file that is never opened.
    pub(super) fn unopened(&self) -> [u8; 32] {
        let (secs, nanos) = self.written;
        let text = format!("{} {secs} {nanos}", self.size);
        sealed(&[b"unopened", text.as_bytes()])
    }
}

fn present<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(why) if file::is_absent(&why) => Ok(None),
        Err(why) => Err(why),
    }
}

#[cfg(unix)]
fn times(meta: &Metadata) -> (Time, Time) {
    (
        file::modified(meta),
        file::changed(meta).unwrap_or((i64::MAX, 0)),
    )
}

#[cfg(windows)]
fn times(meta: &Metadata) -> (Time, Time) {
    use std::os::windows::fs::MetadataExt;
    // Windows counts ticks of 100 ns since 1601.
    let unix = |ticks: u64| {
        let secs = (ticks / 10_000_000).cast_signed() - 11_644_473_600;
        (secs, (ticks % 10_000_000 * 100).cast_signed())
    };
    (unix(meta.last_write_time()), unix(meta.creation_time()))
}

/// The digest of `parts`, each with its length, so no two lists of parts read alike.
pub(super) fn sealed(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for part in parts {
        feed(&mut hash, b"", part);
    }
    hash.finalize().into()
}

pub(super) fn refused(path: &str, what: &str) -> Stop {
    if !shown(path) {
        return Stop::Refused("a protected input could not be inspected".into());
    }
    Stop::Refused(format!("`{path}` {what}"))
}

/// A refusal of `path`, which `lead`s to the folder `to` outside the checkout. `to` passes the same
/// filter as `path` before it is named, so a protected folder such as `.env.local` never shows.
pub(super) fn refused_outside(path: &str, lead: &str, to: &Path) -> Stop {
    let to = match to.to_str().filter(|to| shown(to)) {
        Some(to) => format!("`{to}`"),
        None => "a protected folder".to_owned(),
    };
    refused(
        path,
        &format!("{lead} {to}, outside the checkout, where an edit leaves no sign"),
    )
}

/// Whether a refusal may name `path`. A name in the checkout passes the filter for ignored names.
/// A path outside it, such as a Python environment elsewhere, is no checkout name, so it passes
/// when it holds no credential name.
fn shown(path: &str) -> bool {
    let outside = Path::new(path);
    if outside.is_absolute() {
        return !path.contains('\0') && !fastgate_base::forbidden(outside);
    }
    super::ignored::visible_ignored(path, |_| false)
}

pub(super) fn unreadable(path: &str, why: &io::Error) -> Stop {
    refused(path, &format!("could not be read: {why}"))
}

#[cfg(test)]
mod tests {
    use super::{Stop, refused, refused_outside};
    use std::path::Path;

    fn says(path: &str) -> String {
        match refused(path, "is odd") {
            Stop::Refused(why) => why,
            _ => unreachable!("refused always refuses"),
        }
    }

    #[test]
    fn a_refusal_names_a_path_outside_the_checkout() {
        let outside = if cfg!(windows) {
            "C:/tools/own.pth"
        } else {
            "/tools/own.pth"
        };
        assert_eq!(says(outside), format!("`{outside}` is odd"));
        assert_eq!(says("venv/own.pth"), "`venv/own.pth` is odd");
    }

    #[test]
    fn a_refusal_names_where_a_file_leads_only_when_the_folder_is_not_protected() {
        let (open, private) = if cfg!(windows) {
            ("C:/tools/lib", "C:/tools/.env.local/lib")
        } else {
            ("/tools/lib", "/tools/.env.local/lib")
        };
        let says = |to: &str| match refused_outside("venv/own.pth", "leads to", Path::new(to)) {
            Stop::Refused(why) => why,
            _ => unreachable!("refused always refuses"),
        };
        assert!(
            says(open).contains(&format!("leads to `{open}`")),
            "{}",
            says(open)
        );
        let hidden = says(private);
        assert!(hidden.contains("leads to a protected folder"), "{hidden}");
        assert!(!hidden.contains(".env"), "{hidden}");
    }

    #[test]
    fn a_refusal_never_names_a_credential_file_inside_or_outside_the_checkout() {
        let outside = if cfg!(windows) {
            "C:/tools/.env"
        } else {
            "/tools/.env"
        };
        for path in [outside, "app/.env", "../app/own.pth"] {
            assert_eq!(
                says(path),
                "a protected input could not be inspected",
                "{path}"
            );
        }
    }
}
