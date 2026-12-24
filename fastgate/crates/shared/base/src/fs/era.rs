//! The era of a folder of results: a small file with an ID that no other one has. It is for a disk on
//! which nothing but a deletion works any more.
//!
//! Whoever makes a result remembers the era at its start and keeps the result only when that era
//! still lasts at its end. Whoever has to take back what others are only just making, and finds no
//! room to write that down, ends the era. The next one begins when there is room again.

use super::{atomic, regular};
use std::io;
use std::path::Path;

/// The length of an ID.
const LONG: usize = 36;

/// The era at `path`. `None` when there is none, or when nobody can tell.
pub fn now(path: &Path) -> Option<String> {
    let id = regular::read(path, LONG).ok()??;
    let id = String::from_utf8(id).ok()?;
    // A power cut can leave an empty file.
    (id.len() == LONG).then_some(id)
}

/// Begins an era at `path` unless one lasts. The caller has the folder alone, so no two begin at once.
pub fn begin(path: &Path) -> io::Result<()> {
    if now(path).is_some() {
        return Ok(());
    }
    let id = crate::random::uuid()?;
    atomic::write_unflushed(path, id.as_bytes()).map_err(io::Error::other)
}

/// Ends the era at `path`, so that nothing is kept that began before.
pub fn end(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(()),
        ended => ended,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_era_lasts_until_it_is_ended_and_never_comes_back() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("era");
        end(&path).expect("there was none");
        assert_eq!(now(&path), None);
        begin(&path).expect("begun");
        let first = now(&path);
        assert!(first.is_some());
        begin(&path).expect("it lasts");
        assert_eq!(now(&path), first);
        for lost in [false, true] {
            match lost {
                true => std::fs::write(&path, "").expect("written"),
                false => end(&path).expect("ended"),
            }
            assert_eq!(now(&path), None);
            begin(&path).expect("begun");
            assert!(now(&path).is_some_and(|now| Some(now) != first));
        }
    }
}
