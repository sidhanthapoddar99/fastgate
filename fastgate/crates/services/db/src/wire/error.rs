//! Why a statement or a connection failed.

use std::io;

/// Why a statement or a connection failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PgError {
    /// The socket could not be reached, or broke.
    Io(String),
    /// The server answered something this client does not follow.
    Protocol(String),
    /// Sign-in was refused, or needs something this client does not offer.
    Auth(String),
    /// The server refused a statement: its SQLSTATE and message.
    Server { code: String, message: String },
    /// The broker's own places on the server stayed taken until the waiting target's deadline.
    Busy(String),
}

impl std::fmt::Display for PgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(m) => write!(f, "connection: {m}"),
            Self::Protocol(m) => write!(f, "protocol: {m}"),
            Self::Auth(m) => write!(f, "sign-in: {m}"),
            Self::Server { code, message } => write!(f, "{message} (SQLSTATE {code})"),
            Self::Busy(m) => f.write_str(m),
        }
    }
}

impl PgError {
    /// Why a wait for one of the broker's places failed: `Busy` when it met its deadline.
    pub(crate) fn of_wait(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::TimedOut => Self::Busy(e.to_string()),
            _ => e.into(),
        }
    }
}

impl From<io::Error> for PgError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.to_string())
    }
}
