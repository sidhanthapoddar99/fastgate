//! The store's schema, read only when that creates no file, and only when the store did not change
//! while it was read. A writer may start or stop during the read, so the store and its side files are
//! looked at before and after it, and any change makes the schema unknown: never a number that may be
//! stale.

use super::{StoreInfo, StoreState, as_warning};
use crate::layout::Area;
use crate::regular::{self, Refused};
use crate::store::MIGRATIONS;
use crate::store::peek::{peek, side};
use fast_gate_diag::Diagnostic;
use std::path::Path;

/// The store under the home at `root`.
pub fn info(root: &Path, findings: &mut Vec<Diagnostic>) -> StoreInfo {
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
    let before = Seen::now(path);
    let mut found = Vec::new();
    let info = read(path, &mut found);
    between();
    if Seen::now(path) != before {
        return StoreInfo::unknown(
            "a fast-gate wrote to it while it was read; run the command again",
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

type Stamp = (u64, u64, u64, Option<std::time::SystemTime>);

impl Seen {
    fn now(path: &Path) -> Self {
        let stamp = |p: &Path, contents: bool| {
            std::fs::symlink_metadata(p).ok().map(|m| {
                let (dev, ino) = identity(&m);
                if contents {
                    (dev, ino, m.len(), m.modified().ok())
                } else {
                    (dev, ino, 0, None)
                }
            })
        };
        Self([
            stamp(path, true),
            stamp(&side(path, "-wal"), true),
            stamp(&side(path, "-shm"), false),
        ])
    }
}

#[cfg(unix)]
fn identity(m: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino())
}

#[cfg(not(unix))]
fn identity(_: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Home, Located, Source, Store};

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
