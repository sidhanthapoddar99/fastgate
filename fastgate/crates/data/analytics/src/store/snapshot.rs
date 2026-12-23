//! A private copy of the store to read from, so a reader that must change nothing in the home,
//! such as an export, never makes a `-wal` or `-shm` file there and still sees every committed
//! row, those a brief writer left in the write-ahead log included. The copy is brought up to this
//! build's schema, so what it holds does not depend on which build wrote to the store last.

use super::{Migration, Reader, Store, peek};
use crate::commands::fill_all;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Location, codes::home as code};
use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

/// How many times a copy is taken again when the store changed while it was copied.
const TRIES: usize = 5;

/// The store as it was at one moment, read from a copy that goes when this is dropped.
pub struct Snapshot {
    reader: Reader,
    _copy: tempfile::TempDir,
}

impl Snapshot {
    /// The copy, open for reading.
    pub fn reader(&self) -> &Reader {
        &self.reader
    }

    #[cfg(all(test, unix))]
    pub(crate) fn folder(&self) -> &Path {
        self._copy.path()
    }
}

/// What tells whether a writer changed the store while it was copied: the main file's length and
/// time, which a checkpoint changes, and the log's header, which a restart of the log changes.
/// Frames added to the log meanwhile change neither and are harmless: a frame copied half or with
/// no commit after it is ignored when the copy is read.
#[derive(PartialEq, Eq)]
struct Moment {
    main: (u64, Option<SystemTime>),
    log: Option<Vec<u8>>,
}

impl Reader {
    /// Reads the store at `path` from a private copy of its main file and its write-ahead log,
    /// taken again when a writer changed them meanwhile. Nothing beside `path` is made or changed;
    /// a store that kept changing is an error, never a mix of two moments.
    pub fn snapshot(path: &Path, steps: &[Migration]) -> fastgate_diag::Result<Snapshot> {
        let failed = |what: &str, why: String| {
            Diagnostic::io(&code::STORE_OPEN, path, what, &why)
                .at(Location::file(path))
                .boxed()
        };
        // The copy holds the store's raw rows, so it is its owner's alone from the moment it
        // exists, whatever the umask: a folder of mode 0700 holding files of mode 0600.
        let mut private = tempfile::Builder::new();
        private.prefix("fastgate-store-");
        #[cfg(unix)]
        private.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let copy = private
            .tempdir()
            .map_err(|e| failed("copied", e.to_string()))?;
        let target = copy.path().join("store.sqlite");
        for _ in 0..TRIES {
            let before = moment(path).map_err(|why| failed("copied", why))?;
            copy_file(path, &target).map_err(|why| failed("copied", why))?;
            let log = peek::side(path, "-wal");
            let _ = std::fs::remove_file(peek::side(&target, "-wal"));
            if before.log.is_some() {
                copy_file(&log, &peek::side(&target, "-wal"))
                    .map_err(|why| failed("copied", why))?;
            }
            if moment(path).map_err(|why| failed("copied", why))? == before {
                // A store that cannot be read, or that has no schema yet, is said to be so.
                drop(Self::open(&target, steps)?);
                fill_all(&mut Store::open_at(&target, steps)?)?;
                let reader = Self::open(&target, steps)?;
                return Ok(Snapshot {
                    reader,
                    _copy: copy,
                });
            }
        }
        Err(failed(
            "copied",
            format!("it changed each of {TRIES} times it was copied; try again"),
        ))
    }
}

fn moment(path: &Path) -> Result<Moment, String> {
    let main = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    let log = match regular::open(&peek::side(path, "-wal")) {
        Ok(Some(file)) => {
            let mut header = Vec::with_capacity(32);
            file.take(32)
                .read_to_end(&mut header)
                .map_err(|e| e.to_string())?;
            Some(header)
        }
        Ok(None) => None,
        Err(why) => return Err(refused(why)),
    };
    Ok(Moment {
        main: (main.len(), main.modified().ok()),
        log,
    })
}

/// Copies the regular file at `from`, never through a link, to `to`, which only its owner reads.
fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    let mut source = match regular::open(from) {
        Ok(Some(file)) => file,
        Ok(None) => return Err(format!("{} went away", from.display())),
        Err(why) => return Err(refused(why)),
    };
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut target = options.open(to).map_err(|e| e.to_string())?;
    std::io::copy(&mut source, &mut target).map_err(|e| e.to_string())?;
    Ok(())
}

fn refused(why: Refused) -> String {
    match why {
        Refused::NotRegular(what) => format!("it is {what}, not a file"),
        Refused::TooLong => "it is too long".into(),
        Refused::Failed(e) => e.to_string(),
    }
}
