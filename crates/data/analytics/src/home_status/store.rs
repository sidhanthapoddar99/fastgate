//! The store's schema, read only when that creates no file, and only when the store did not change
//! while it was read. A writer may start or stop during the read, so the store and its side files are
//! looked at before and after it, and any change makes the schema unknown: never a number that may be
//! stale.

use super::{StoreInfo, StoreState, as_warning};
use crate::store::MIGRATIONS;
use crate::store::peek::{peek, side};
use fastgate_base::fs::file::{self, FileId};
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::Diagnostic;
use fastgate_store::Area;
use std::path::Path;

/// The store under the home at `root`.
pub(super) fn info(root: &Path, findings: &mut Vec<Diagnostic>) -> StoreInfo {
    info_with(&Area::Store.path(root), findings, || {})
}

/// [`info`] for the store at `path`, running `between` after the read and before the second look,
/// so a test can change the store there.
fn info_with(path: &Path, findings: &mut Vec<Diagnostic>, between: impl FnOnce()) -> StoreInfo {
    match regular::absent_or_regular(path) {
        Ok(false) => return StoreInfo::of(StoreState::Absent),
        Ok(true) => {}
        Err(Refused::NotRegular(what)) => {
            return StoreInfo::unknown(format!("it is {what}, not a regular file"));
        }
        Err(Refused::TooLong) => return StoreInfo::unknown("it could not be read"),
        Err(Refused::Failed(e)) => return StoreInfo::unknown(format!("it could not be read: {e}")),
    }
    let before = match Seen::now(path) {
        Ok(before) => before,
        Err(error) => return StoreInfo::unknown(error.to_string()),
    };
    let mut found = Vec::new();
    let info = read(path, &mut found);
    between();
    if !Seen::now(path).is_ok_and(|after| after == before) {
        return StoreInfo::unknown(
            "a fastgate wrote to it while it was read; run the command again",
        );
    }
    findings.extend(found);
    info
}

fn read(path: &Path, findings: &mut Vec<Diagnostic>) -> StoreInfo {
    match peek(path) {
        Ok(s) if s.written == 0 => StoreInfo::of(StoreState::NotSetUp),
        Ok(s) => {
            let known = MIGRATIONS.last().map_or(0, |m| m.version);
            if let Err(d) = crate::store::check_usable(path, s, known) {
                findings.push(as_warning(*d));
            }
            StoreInfo {
                schema: Some(s),
                ..StoreInfo::of(StoreState::Ready)
            }
        }
        Err(why) => StoreInfo::unknown(why),
    }
}

/// What a writer changes: the store's and the `-wal` file's identity, size and time, and whether the
/// `-shm` file is there and which file it is. The `-shm` file's contents are left out, because a
/// reader writes to it too.
#[derive(Debug, PartialEq, Eq)]
struct Seen([Option<Stamp>; 3]);

type Stamp = (FileId, u64, Option<std::time::SystemTime>);

impl Seen {
    fn now(path: &Path) -> std::io::Result<Self> {
        let stamp = |p: &Path, contents: bool| {
            let meta = match std::fs::symlink_metadata(p) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            if file::is_link(&meta) || !meta.is_file() {
                return Err(std::io::Error::other("a store entry is not a plain file"));
            }
            let id = file::id_with_metadata(p, &meta)?;
            Ok(Some(if contents {
                (id, meta.len(), meta.modified().ok())
            } else {
                (id, 0, None)
            }))
        };
        Ok(Self([
            stamp(path, true)?,
            stamp(&side(path, "-wal"), true)?,
            stamp(&side(path, "-shm"), false)?,
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use fastgate_store::{Home, Located, Source};

    #[test]
    fn a_store_written_during_the_read_is_unknown_never_a_stale_number() {
        let dir = tempfile::tempdir().expect("temp");
        let located = Located {
            path: dir.path().join("h"),
            source: Source::Variable,
        };
        let home = Home::open(&located).expect("open");
        drop(Store::open(&home).expect("store"));
        let path = home.path(Area::Store);
        let mut findings = Vec::new();
        let steady = info_with(&path, &mut findings, || {});
        assert_eq!(steady.state, StoreState::Ready);
        let raced = info_with(&path, &mut findings, || {
            let mut store = Store::open(&home).expect("a writer");
            store
                .batch(|tx| tx.execute("INSERT INTO meta VALUES ('raced', 'x')", []))
                .expect("write");
        });
        assert_eq!(raced.state, StoreState::Unknown, "{raced:?}");
        assert!(
            raced
                .reason
                .unwrap_or_default()
                .contains("while it was read")
        );
    }
}
