//! The home's `VERSION` file: the state format, one positive whole number and at most one newline.
//! Formats only move forward; a home in a newer format than this build knows is never written to.
//!
//! The file is read with care, because the home is shared and may hold anything: only a regular file
//! is opened, never through a link and never blocking on a pipe; at most a few bytes are read; and a
//! diagnostic never quotes the contents.

use crate::layout::VERSION_FILE;
use fast_gate_diag::{Diagnostic, Location, Result, codes::home as code};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

/// The state format this build reads and writes.
pub const STATE_FORMAT: u32 = 1;

/// The most bytes a valid file holds: ten digits and a newline.
const MAX_BYTES: u64 = 11;

/// Why the file could not be opened.
enum Open {
    Missing,
    NotRegular(&'static str),
    Failed(io::Error),
}

/// The format in the home at `root`, or `None` when it has no `VERSION` file yet.
pub fn read(root: &Path) -> Result<Option<u32>> {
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
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            error(
                &code::HOME_IO,
                &path,
                format!("{} could not be read: {e}", path.display()),
            )
        })?;
    parse(&bytes).map(Some).ok_or_else(|| {
        error(
            &code::BAD_VERSION_FILE,
            &path,
            format!("{} does not hold one positive whole number", path.display()),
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

/// The number in a `VERSION` file's bytes: ASCII digits and at most one trailing newline.
pub fn parse(bytes: &[u8]) -> Option<u32> {
    let digits = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits)
        .ok()?
        .parse()
        .ok()
        .filter(|v| *v > 0)
}

/// The file's text for this build's format.
pub fn text() -> String {
    format!("{STATE_FORMAT}\n")
}

/// An error unless this build can use a home in `format`.
pub fn check(root: &Path, format: u32) -> Result<()> {
    if format > STATE_FORMAT {
        return Err(Box::new(Diagnostic::error(
            &code::NEWER_HOME,
            format!(
                "{} is in state format {format}; this fast-gate knows formats up to {STATE_FORMAT}",
                root.display()
            ),
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_positive_whole_number_parses() {
        assert_eq!(parse(b"1\n"), Some(1));
        assert_eq!(parse(b"12"), Some(12));
        for bad in [
            &b""[..],
            b"\n",
            b"1\n\n",
            b" 1",
            b"1.0",
            b"0",
            b"x",
            b"99999999999",
            b"\xff1",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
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
        std::fs::write(dir.path().join(VERSION_FILE), "1".repeat(1 << 20)).expect("write");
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
        std::fs::write(dir.path().join("real"), "1\n").expect("write");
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
    fn a_newer_format_is_refused() {
        let d = check(Path::new("/h"), STATE_FORMAT + 1).expect_err("newer");
        assert_eq!(d.code.id, code::NEWER_HOME.id);
        assert!(check(Path::new("/h"), STATE_FORMAT).is_ok());
    }
}
