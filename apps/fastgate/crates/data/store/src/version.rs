//! The home's `VERSION` file: two positive whole numbers, the state format the home was written in
//! and the oldest format that can still use it, separated by one space, with at most one newline.
//! A newer build raises the first when it opens the home; the second stays 1, because a breaking
//! change uses new names beside the old instead of changing what is there. A build refuses only a
//! home whose oldest usable format is newer than it.
//!
//! The file is read with care, because the home is shared and may hold anything: only a regular file
//! is opened, never through a link and never blocking on a pipe; at most a few bytes are read; and a
//! diagnostic never quotes the contents.

use crate::layout::VERSION_FILE;
use fastgate_base::fs::atomic::{self, Written};
use fastgate_base::fs::io_fault;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Location, Result, codes::home as code};
use std::io::ErrorKind;
use std::path::Path;

/// The state format this build writes.
pub const STATE_FORMAT: u32 = 1;

/// The oldest format that can use a home this build writes. It never rises: a breaking change never
/// alters an existing file or folder in place, but uses new names beside the old, such as
/// `store-v3.sqlite`, so every older build keeps working with what it knows.
pub const OLDEST_USABLE: u32 = 1;

/// The most bytes a valid file holds: two ten-digit numbers, a space and a newline.
const MAX_BYTES: usize = 22;

/// The two numbers of a `VERSION` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Version {
    /// The format the home was written in.
    pub written: u32,
    /// The oldest format that can still use it.
    pub oldest: u32,
}

impl Version {
    /// What this build writes.
    pub const OURS: Version = Version {
        written: STATE_FORMAT,
        oldest: OLDEST_USABLE,
    };

    /// The file's text.
    pub fn text(self) -> String {
        format!("{} {}\n", self.written, self.oldest)
    }

    /// Whether a build that writes `ours` can use a home in this version.
    pub fn usable_by(self, ours: Version) -> bool {
        self.oldest <= ours.written
    }
}

/// The version of the home at `root`, or `None` when it has no `VERSION` file yet.
pub fn read(root: &Path) -> Result<Option<Version>> {
    let path = root.join(VERSION_FILE);
    match regular::read(&path, MAX_BYTES) {
        Ok(None) => Ok(None),
        Ok(Some(bytes)) => parse(&bytes).map(Some).ok_or_else(|| malformed(&path)),
        Err(refused) => Err(refusal(&path, refused)),
    }
}

/// The diagnostic for a `VERSION` file that could not be used.
fn refusal(path: &Path, refused: Refused) -> Box<Diagnostic> {
    match refused {
        Refused::NotRegular(what) => Diagnostic::error(
            &code::VERSION_NOT_FILE,
            format!("{} is {what}, not a regular file", path.display()),
        )
        .at(Location::file(path))
        .boxed(),
        Refused::TooLong => malformed(path),
        Refused::Failed(e) => io_fault(path, "read", &e),
    }
}

fn malformed(path: &Path) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::BAD_VERSION_FILE,
        format!(
            "{} does not hold two positive whole numbers, the newer first",
            path.display()
        ),
    )
    .at(Location::file(path))
    .boxed()
}

/// The version in a `VERSION` file's bytes: two ASCII numbers, one space, at most one newline, and
/// the oldest usable format no newer than the format written.
pub fn parse(bytes: &[u8]) -> Option<Version> {
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let mut parts = body.split(|b| *b == b' ');
    let written = number(parts.next()?)?;
    let oldest = number(parts.next()?)?;
    if parts.next().is_some() || oldest > written {
        return None;
    }
    Some(Version { written, oldest })
}

fn number(digits: &[u8]) -> Option<u32> {
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits)
        .ok()?
        .parse()
        .ok()
        .filter(|v| *v > 0)
}

/// Raises the home's written format to `ours.written` when it is lower, and returns the version on
/// disk afterwards, with how durable the write was when this call wrote. The second number is kept.
///
/// The file is locked, read again and replaced while the lock is held, so two builds that raise at
/// once never lower what the other wrote. The lock is on the file, which a replace swaps out, so a
/// process that waited on the old file sees that the path names a new one and starts again. It is
/// a record lock, so a reader of the file is never stopped by it.
pub fn raise(root: &Path, ours: Version) -> Result<(Version, Option<Written>)> {
    let path = root.join(VERSION_FILE);
    for _ in 0..100 {
        let file = match regular::open(&path) {
            Ok(Some(f)) => f,
            Ok(None) => return Err(io_fault(&path, "raised", &ErrorKind::NotFound.into())),
            Err(refused) => return Err(refusal(&path, refused)),
        };
        let lock = match fastgate_base::fs::record_lock::RecordLock::exclusive(file, &path) {
            Ok(lock) => lock,
            // Another process replaced the file after it was opened here: start again.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(io_fault(&path, "locked", &e)),
        };
        let file = lock.file();
        if !still_at(file, &path).map_err(|e| io_fault(&path, "read", &e))? {
            continue;
        }
        let bytes = regular::read_from(file, MAX_BYTES).map_err(|r| refusal(&path, r))?;
        let found = parse(&bytes).ok_or_else(|| malformed(&path))?;
        if found.written >= ours.written {
            return Ok((found, None));
        }
        let next = Version {
            written: ours.written,
            oldest: found.oldest,
        };
        let written = atomic::write(&path, next.text().as_bytes())?;
        return Ok((next, Some(written)));
    }
    Err(io_fault(
        &path,
        "raised",
        &std::io::Error::other("other processes kept replacing it"),
    ))
}

/// Whether `path` still names the open `file`.
fn still_at(file: &std::fs::File, path: &Path) -> std::io::Result<bool> {
    let open = fastgate_base::fs::file::id_from_file(file)?;
    match fastgate_base::fs::file::id_at(path) {
        Ok(now) => Ok(now == open),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// An error unless a build that writes `ours` can use the home at `root`, in `found`.
pub fn check(root: &Path, found: Version, ours: Version) -> Result<()> {
    if found.usable_by(ours) {
        return Ok(());
    }
    Err(Diagnostic::error(
        &code::NEWER_HOME,
        format!(
            "{} needs state format {} or newer; this fastgate writes format {}",
            root.display(),
            found.oldest,
            ours.written
        ),
    )
    .at(Location::file(root.join(VERSION_FILE)))
    .boxed())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(written: u32, oldest: u32) -> Version {
        Version { written, oldest }
    }

    #[test]
    fn only_two_positive_numbers_the_newer_first_parse() {
        assert_eq!(parse(b"1 1\n"), Some(v(1, 1)));
        assert_eq!(parse(b"12 3"), Some(v(12, 3)));
        assert_eq!(parse(Version::OURS.text().as_bytes()), Some(Version::OURS));
        let bad: [&[u8]; 14] = [
            b"",
            b"\n",
            b"1",
            b"1\n",
            b"1 1\n\n",
            b" 1 1",
            b"1  1",
            b"1 2",
            b"1.0 1",
            b"0 0",
            b"x 1",
            b"99999999999 1",
            b"\xff1 1",
            b"1 1 1",
        ];
        for bytes in bad {
            assert_eq!(parse(bytes), None, "{bytes:?}");
        }
    }

    fn read_err(dir: &Path) -> Box<Diagnostic> {
        read(dir).expect_err("an error")
    }

    #[test]
    fn missing_is_none_and_malformed_is_an_error_that_never_quotes() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(read(dir.path()).expect("read"), None);
        std::fs::write(dir.path().join(VERSION_FILE), "secret-token\n").expect("write");
        let d = read_err(dir.path());
        assert_eq!(d.code.id, code::BAD_VERSION_FILE.id);
        assert!(!d.cause.contains("secret"), "{}", d.cause);
    }

    #[test]
    fn a_long_file_is_malformed_after_a_bounded_read() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(dir.path().join(VERSION_FILE), "1 ".repeat(1 << 20)).expect("write");
        assert_eq!(read_err(dir.path()).code.id, code::BAD_VERSION_FILE.id);
    }

    #[test]
    fn a_read_that_fills_the_buffer_is_malformed_even_when_its_start_parses() {
        let dir = tempfile::tempdir().expect("temp");
        let full = format!("{:0>10} {:0>10}\n", 1, 1);
        assert_eq!(full.len(), MAX_BYTES);
        std::fs::write(dir.path().join(VERSION_FILE), &full).expect("write");
        assert_eq!(
            read(dir.path()).expect("read"),
            Some(v(1, 1)),
            "the limit reads"
        );
        // 23 bytes that parse as `1 1`: a reader that took 23 bytes and parsed them would accept it.
        let over = format!("{:0>20} 1\n", 1);
        assert_eq!(over.len(), MAX_BYTES + 1);
        assert_eq!(parse(over.as_bytes()), Some(v(1, 1)));
        for text in [over.clone(), format!("{over}more")] {
            std::fs::write(dir.path().join(VERSION_FILE), &text).expect("write");
            assert_eq!(read_err(dir.path()).code.id, code::BAD_VERSION_FILE.id);
        }
    }

    #[test]
    fn a_folder_is_the_wrong_type() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::create_dir(dir.path().join(VERSION_FILE)).expect("mkdir");
        assert_eq!(read_err(dir.path()).code.id, code::VERSION_NOT_FILE.id);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_the_wrong_type_even_to_a_good_file() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(dir.path().join("real"), "1 1\n").expect("write");
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join(VERSION_FILE))
            .expect("link");
        assert_eq!(read_err(dir.path()).code.id, code::VERSION_NOT_FILE.id);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_the_wrong_type_and_does_not_block() {
        let dir = tempfile::tempdir().expect("temp");
        let ok = std::process::Command::new("mkfifo")
            .arg(dir.path().join(VERSION_FILE))
            .status()
            .expect("mkfifo runs")
            .success();
        assert!(ok, "mkfifo failed");
        assert_eq!(read_err(dir.path()).code.id, code::VERSION_NOT_FILE.id);
    }

    #[test]
    fn the_oldest_usable_format_never_rises() {
        assert_eq!(
            OLDEST_USABLE, 1,
            "a breaking change uses new names beside the old; it never raises the home's oldest \
             usable format, which would lock out every pinned build"
        );
    }

    #[test]
    fn only_a_newer_oldest_usable_format_is_refused() {
        let ours = v(2, 1);
        assert!(
            check(Path::new("/h"), v(5, 2), ours).is_ok(),
            "additive steps are usable"
        );
        let d = check(Path::new("/h"), v(5, 3), ours).expect_err("breaking");
        assert_eq!(d.code.id, code::NEWER_HOME.id);
        assert!(d.location.is_some(), "the refusal names the VERSION file");
        assert!(
            check(Path::new("/h"), v(1, 1), ours).is_ok(),
            "older homes are usable"
        );
    }
}
