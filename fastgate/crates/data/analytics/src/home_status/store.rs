//! The store's schema, read only when that creates no file, and only when the store did not change
//! while it was read. A writer may start or stop during the read, so the store and its side files are
//! looked at before and after it, and any change makes the schema unknown: never a number that may be
//! stale.

use super::{StoreInfo, StoreState, as_warning};
use crate::store::peek::peek;
use crate::store::{MIGRATIONS, StoreStamp};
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
    let before = match StoreStamp::of(path) {
        Ok(before) => before,
        Err(error) => return StoreInfo::unknown(error.to_string()),
    };
    let mut found = Vec::new();
    let info = read(path, &mut found);
    between();
    if !StoreStamp::of(path).is_ok_and(|after| after == before) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use fastgate_store::Home;

    #[test]
    fn a_store_written_during_the_read_is_unknown_never_a_stale_number() {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::fixture(dir.path().join("h"));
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
