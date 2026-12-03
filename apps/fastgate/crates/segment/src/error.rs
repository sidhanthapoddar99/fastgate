//! The one error type of the crate.

use std::fmt;
use std::io;

/// Why a segment or a seal could not be written or read.
#[derive(Debug)]
pub enum Error {
    /// Reading or writing the bytes failed.
    Io(io::Error),
    /// The bytes break the layout: a check failed, a field is out of range, or the file is short.
    Malformed(&'static str),
    /// A value passes a limit the layout sets, so it cannot be written.
    Limit(&'static str),
    /// A seal's own check holds, but its authentication code is not the one the caller computes.
    Unauthenticated,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "reading or writing the store failed: {e}"),
            Error::Malformed(what) => write!(f, "the file breaks its layout: {what}"),
            Error::Limit(what) => write!(f, "past a limit of the layout: {what}"),
            Error::Unauthenticated => f.write_str("the seal was not written with this home's key"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
