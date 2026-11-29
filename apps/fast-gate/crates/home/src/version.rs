//! The home's `VERSION` file: the state format, one whole number and a newline. Formats only move
//! forward; a home in a newer format than this build knows is never written to.

use crate::layout::VERSION_FILE;
use fast_gate_diag::{Diagnostic, Location, codes::home as code};
use std::io::ErrorKind;
use std::path::Path;

/// The state format this build reads and writes.
pub const STATE_FORMAT: u32 = 1;

/// The format in the home at `root`, or `None` when it has no `VERSION` file yet.
pub fn read(root: &Path) -> crate::Result<Option<u32>> {
    let path = root.join(VERSION_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Box::new(
                Diagnostic::error(
                    &code::HOME_IO,
                    format!("{} could not be read: {e}", path.display()),
                )
                .at(Location::file(&path)),
            ));
        }
    };
    parse(&text).map(Some).ok_or_else(|| {
        Box::new(
            Diagnostic::error(
                &code::BAD_VERSION_FILE,
                format!(
                    "{} holds `{}`, not one whole number",
                    path.display(),
                    text.trim_end()
                ),
            )
            .at(Location::file(&path)),
        )
    })
}

/// The number in a `VERSION` file's text: digits and at most one trailing newline.
pub fn parse(text: &str) -> Option<u32> {
    let digits = text.strip_suffix('\n').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|v| *v > 0)
}

/// The file's text for this build's format.
pub fn text() -> String {
    format!("{STATE_FORMAT}\n")
}

/// An error unless this build can use a home in `format`.
pub fn check(root: &Path, format: u32) -> crate::Result<()> {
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
        assert_eq!(parse("1\n"), Some(1));
        assert_eq!(parse("12"), Some(12));
        for bad in ["", "\n", "1\n\n", " 1", "1.0", "0", "x", "99999999999"] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_missing_file_is_none_and_a_bad_one_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(read(dir.path()).expect("read"), None);
        std::fs::write(dir.path().join(VERSION_FILE), "two\n").expect("write");
        let d = read(dir.path()).expect_err("bad");
        assert_eq!(d.code.id, code::BAD_VERSION_FILE.id);
    }

    #[test]
    fn a_newer_format_is_refused() {
        let d = check(Path::new("/h"), STATE_FORMAT + 1).expect_err("newer");
        assert_eq!(d.code.id, code::NEWER_HOME.id);
        assert!(check(Path::new("/h"), STATE_FORMAT).is_ok());
    }
}
