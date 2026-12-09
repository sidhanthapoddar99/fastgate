//! Reading the store's two numbers without creating, locking or changing anything. Shared by the
//! writer's preflight, which refuses a store this build cannot use before it touches it, and by
//! `home status`.
//!
//! With no `-wal` file no process has the store open and the file is complete, so it is read as
//! unchangeable, which takes no lock and creates nothing. With both `-wal` and `-shm` an ordinary
//! read-only connection creates nothing, and a read-only connection never checkpoints, so it leaves
//! a killed writer's `-wal` as it was. A `-wal` without `-shm` cannot be read without creating one.

use super::migrate::{self, Schema};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

/// The store's two numbers, or why they cannot be read without changing anything.
pub(crate) fn peek(path: &Path) -> Result<Schema, String> {
    let conn = match (side(path, "-wal").exists(), side(path, "-shm").exists()) {
        (false, _) => immutable(path)?,
        (true, true) => Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|e| e.to_string())?,
        (true, false) => {
            return Err(
                "it has a -wal file but no -shm file, and reading it would create one".into(),
            );
        }
    };
    migrate::schema(&conn, path).map_err(|d| d.cause.clone())
}

/// `path` with `suffix` appended, such as the store's `-wal` file.
pub(crate) fn side(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

/// A read-only connection that treats the file as unchangeable: no lock, no side file.
pub(super) fn immutable(path: &Path) -> Result<Connection, String> {
    let text = path.to_str().ok_or("its path is not UTF-8")?;
    let escaped = text
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    Connection::open_with_flags(format!("file:{escaped}?immutable=1"), flags)
        .map_err(|e| e.to_string())
}
