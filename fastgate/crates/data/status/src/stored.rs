//! One read of the store kept with the stamp of its files, so a reader reads again only after a
//! write or when the read is old enough.

use fastgate_analytics::timings::open_reader_within;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

/// How long a read waits for a store that another program has locked. fastgate's own writers never
/// lock readers out, and a view must not stand still for one that does.
const LOCKED: Duration = Duration::from_secs(2);

/// The last read of the store, with the stamp of its files then. `None` is no store yet.
pub(crate) struct Stored<T> {
    pub(crate) at: Instant,
    pub(crate) stamp: Stamp,
    pub(crate) read: Result<Option<T>, String>,
}

impl<T> Stored<T> {
    /// Whether this read still stands: the files are unchanged, or it is younger than `every`.
    pub(crate) fn stands(
        slot: Option<&Self>,
        stamp: &Stamp,
        now: Instant,
        every: Duration,
    ) -> bool {
        slot.is_some_and(|s| s.stamp == *stamp || now - s.at < every)
    }

    /// Reads the store in the home at `home` with `read`.
    pub(crate) fn read(
        home: &Path,
        stamp: Stamp,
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

/// The store's files' sizes and change times: a write changes one of them.
pub(crate) type Stamp = [(u64, Option<SystemTime>); 2];

/// The store file's and its write-ahead log's sizes and change times.
pub(crate) fn stamp(home: &Path) -> Stamp {
    let store = fastgate_store::Area::Store.path(home);
    let mut wal = store.clone().into_os_string();
    wal.push("-wal");
    let one = |path: &std::path::Path| {
        std::fs::metadata(path)
            .map(|m| (m.len(), m.modified().ok()))
            .unwrap_or((0, None))
    };
    [one(&store), one(Path::new(&wal))]
}
