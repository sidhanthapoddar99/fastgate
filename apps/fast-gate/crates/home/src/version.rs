//! The home's `VERSION` file: two positive whole numbers, the state format the home was written in
//! and the oldest format that can still use it, separated by one space, with at most one newline.
//! An additive change raises only the first, so older builds keep working; a build refuses only a
//! home whose oldest usable format is newer than it.
//!
//! The file is read with care, because the home is shared and may hold anything: only a regular file
//! is opened, never through a link and never blocking on a pipe; at most a few bytes are read; and a
//! diagnostic never quotes the contents.

use crate::layout::VERSION_FILE;
use fast_gate_diag::{Diagnostic, Location, Result, codes::home as code};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

/// The state format this build writes.
pub const STATE_FORMAT: u32 = 1;

/// The oldest format that can use a home this build writes. It rises only with a breaking change.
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

/// Why the file could not be opened.
enum Open {
    Missing,
    NotRegular(&'static str),
    Failed(io::Error),
}

/// The version of the home at `root`, or `None` when it has no `VERSION` file yet.
pub fn read(root: &Path) -> Result<Option<Version>> {
    let path = root.join(VERSION_FILE);
    let file = match open_regular(&path) {
        Ok(f) => f,
        Err(Open::Missing) => return Ok(None),
        Err(Open::NotRegular(what)) => {
            return Err(error(
                &code::VERSION_NOT_FILE,
                &path,
                format!("{} is {what}, not a regular file", path.display()),
            ));
        }
        Err(Open::Failed(e)) => {
            return Err(error(
                &code::HOME_IO,
                &path,
                format!("{} could not be read: {e}", path.display()),
            ));
        }
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            error(
                &code::HOME_IO,
                &path,
                format!("{} could not be read: {e}", path.display()),
            )
        })?;
    let parsed = (bytes.len() <= MAX_BYTES).then(|| parse(&bytes)).flatten();
    parsed.map(Some).ok_or_else(|| {
        error(
            &code::BAD_VERSION_FILE,
            &path,
            format!(
                "{} does not hold two positive whole numbers, the newer first",
                path.display()
            ),
        )
    })
}

fn error(c: &'static fast_gate_diag::Code, path: &Path, cause: String) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(c, cause).at(Location::file(path)))
}

/// Opens `path` only when it is a regular file, without following a link or blocking on a pipe.
fn open_regular(path: &Path) -> std::result::Result<File, Open> {
    let file = open_no_follow(path).map_err(|e| match e.kind() {
        ErrorKind::NotFound => Open::Missing,
        _ if is_link_error(&e) => Open::NotRegular("a symbolic link"),
        _ => Open::Failed(e),
    })?;
    let meta = file.metadata().map_err(Open::Failed)?;
    if meta.is_file() {
        Ok(file)
    } else if meta.is_dir() {
        Err(Open::NotRegular("a folder"))
    } else {
        Err(Open::NotRegular("a pipe, socket or device"))
    }
}

#[cfg(unix)]
fn open_no_follow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(unix)]
fn is_link_error(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ELOOP)
}

#[cfg(not(unix))]
fn open_no_follow(path: &Path) -> io::Result<File> {
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::other("a symbolic link"));
    }
    File::open(path)
}

#[cfg(not(unix))]
fn is_link_error(e: &io::Error) -> bool {
    e.to_string() == "a symbolic link"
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

/// An error unless a build that writes `ours` can use the home at `root`, in `found`.
pub fn check(root: &Path, found: Version, ours: Version) -> Result<()> {
    if found.usable_by(ours) {
        return Ok(());
    }
    Err(Box::new(Diagnostic::error(
        &code::NEWER_HOME,
        format!(
            "{} needs state format {} or newer; this fast-gate writes format {}",
            root.display(),
            found.oldest,
            ours.written
        ),
    )))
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
        let mut text = "1 1\n".to_owned();
        text.push_str(&"\n".repeat(30));
        std::fs::write(dir.path().join(VERSION_FILE), &text).expect("write");
        assert_eq!(read_err(dir.path()).code.id, code::BAD_VERSION_FILE.id);
        let full = format!("{:0>10} {:0>10}\n", 1, 1);
        assert_eq!(full.len(), 22);
        std::fs::write(dir.path().join(VERSION_FILE), &full).expect("write");
        assert!(
            read(dir.path()).expect("read").is_some(),
            "22 bytes is the limit"
        );
        std::fs::write(dir.path().join(VERSION_FILE), format!("{full}x")).expect("write");
        assert_eq!(read_err(dir.path()).code.id, code::BAD_VERSION_FILE.id);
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
    fn only_a_newer_oldest_usable_format_is_refused() {
        let ours = v(2, 1);
        assert!(
            check(Path::new("/h"), v(5, 2), ours).is_ok(),
            "additive steps are usable"
        );
        let d = check(Path::new("/h"), v(5, 3), ours).expect_err("breaking");
        assert_eq!(d.code.id, code::NEWER_HOME.id);
        assert!(
            check(Path::new("/h"), v(1, 1), ours).is_ok(),
            "older homes are usable"
        );
    }
}
