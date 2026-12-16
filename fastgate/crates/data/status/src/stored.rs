//! One read of the store kept with the stamp of its files, so a reader reads again only after a
//! write or when the read is old enough.

use fastgate_analytics::store::StoreStamp;
use fastgate_analytics::timings::open_reader_within;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a read waits for a store that another program has locked. fastgate's own writers never
/// lock readers out, and a view must not stand still for one that does.
const LOCKED: Duration = Duration::from_secs(2);

/// The last read of the store, with the stamp of its files then. `None` is no store yet.
pub(crate) struct Stored<T> {
    pub(crate) at: Instant,
    pub(crate) stamp: Option<StoreStamp>,
    pub(crate) read: Result<Option<T>, String>,
}

impl<T> Stored<T> {
    /// Whether this read still stands: the files are unchanged, or it is younger than `every`. A
    /// store that could not be stamped never counts as unchanged.
    pub(crate) fn stands(
        slot: Option<&Self>,
        stamp: Option<StoreStamp>,
        now: Instant,
        every: Duration,
    ) -> bool {
        slot.is_some_and(|s| s.stamp.zip(stamp).is_some_and(|(a, b)| a == b) || now - s.at < every)
    }

    /// Reads the store in the home at `home` with `read`.
    pub(crate) fn read(
        home: &Path,
        stamp: Option<StoreStamp>,
        now: Instant,
        read: impl FnOnce(&fastgate_analytics::Reader) -> fastgate_diag::Result<T>,
    ) -> Self {
        let read = open_reader_within(home, LOCKED)
            .and_then(|reader| reader.map(|r| read(&r)).transpose())
            .map_err(|d| d.cause.clone());
        Self {
            at: now,
            stamp,
            read,
        }
    }
}

/// The stamp of the store in the home at `home`, or `None` when it could not be taken.
pub(crate) fn stamp(home: &Path) -> Option<StoreStamp> {
    StoreStamp::of(&fastgate_store::Area::Store.path(home)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store file replaced by another of the same size and time is another store, so a read of
    /// the first no longer stands, however young.
    #[test]
    fn a_read_stands_only_on_the_same_store_files() {
        let dir = tempfile::tempdir().expect("temp");
        let store = fastgate_store::Area::Store.path(dir.path());
        std::fs::create_dir_all(store.parent().expect("a folder")).expect("folder");
        std::fs::write(&store, "one").expect("store");
        let now = Instant::now();
        let read = |stamp| Stored::<()> {
            at: now,
            stamp,
            read: Ok(None),
        };
        let kept = read(stamp(dir.path()));
        let never = Duration::ZERO;
        assert!(Stored::stands(Some(&kept), stamp(dir.path()), now, never));
        let time = std::fs::metadata(&store).and_then(|m| m.modified());
        let other = store.with_extension("other");
        std::fs::write(&other, "two").expect("other");
        let file = std::fs::File::options().write(true).open(&other);
        file.and_then(|f| f.set_modified(time?)).expect("time");
        std::fs::rename(&other, &store).expect("replace");
        assert!(!Stored::stands(Some(&kept), stamp(dir.path()), now, never));
    }

    /// A store that could not be stamped is read again once the read is old enough, never kept as
    /// unchanged.
    #[test]
    fn a_read_without_a_stamp_stands_only_while_young() {
        let now = Instant::now();
        let kept = Stored::<()> {
            at: now,
            stamp: None,
            read: Ok(None),
        };
        assert!(!Stored::stands(Some(&kept), None, now, Duration::ZERO));
        assert!(Stored::stands(
            Some(&kept),
            None,
            now,
            Duration::from_secs(1)
        ));
    }
}
