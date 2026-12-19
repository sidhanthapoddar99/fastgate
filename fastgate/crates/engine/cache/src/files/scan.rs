//! One pass over a checkout: what is at each path that Git lists.

use super::Stop;
use super::list::List;
use super::pool::each;
use super::seen::{Kind, Look, Seen};
use super::stamp::{OmittedStamp, Stamp, quiet_before};
use crate::key::feed;
use crate::outputs::excluded;
use fastgate_base::forbidden;
use fastgate_base::fs::{file, inspect, regular};
use fastgate_workspace::boundary::Tracking;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Instant, SystemTime};

/// Caps on hashing recently written regular files omitted by a scoped look.
const MAX_RACY_OMITTED_FILES: usize = 32;
const MAX_RACY_OMITTED_BYTES: u64 = 4 << 20;

enum OmittedRow {
    Quiet(OmittedStamp),
    Racy(OmittedStamp, [u8; 32]),
    Unprovable,
}

/// What a look found at each path.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Table {
    /// Sorted.
    pub(super) paths: Arc<Vec<String>>,
    /// `None` for an omitted file, an excluded credential or a refused look.
    pub(super) seen: Arc<Vec<Option<Seen>>>,
    /// Why nothing stands for a listed path, such as a link to a folder outside the checkout.
    pub(super) refused: Arc<BTreeMap<String, String>>,
}

impl Table {
    pub(super) fn position(&self, path: &str) -> Option<usize> {
        let found = self
            .paths
            .binary_search_by(|known| known.as_str().cmp(path));
        found.ok()
    }

    /// Where `path` is, which is most often the place `at` that it has in another list.
    pub(super) fn near(&self, at: usize, path: &str) -> Option<usize> {
        match self.paths.get(at) {
            Some(known) if known == path => Some(at),
            _ => self.position(path),
        }
    }

    pub(super) fn at(&self, path: &str) -> Option<Seen> {
        self.seen[self.position(path)?]
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = (&str, Option<Seen>)> {
        let paths = self.paths.iter().map(String::as_str);
        paths.zip(self.seen.iter().copied())
    }
}

/// One pass over the files, which may have run out of time halfway.
pub(super) struct Scan {
    pub(super) paths: Arc<Vec<String>>,
    pub(super) rows: Vec<Result<Option<Seen>, Stop>>,
    /// How many files this pass read.
    pub(super) read: usize,
    /// How many of those an index could answer for next time, if it were written again.
    pub(super) stale: usize,
    /// Revision digest of every regular file omitted by a scoped look, or `None` when an omitted
    /// file was too recent to vouch for safely without reading it (such as a private file).
    pub(super) omitted: Option<[u8; 32]>,
}

impl Scan {
    /// The whole answer, or why there is none. A path that nothing can stand for stops only those
    /// who need it.
    pub(super) fn finish(self) -> Result<Table, Stop> {
        let mut refused = BTreeMap::new();
        let mut seen = Vec::with_capacity(self.rows.len());
        for (path, row) in self.paths.iter().zip(self.rows) {
            seen.push(match row {
                Err(Stop::Refused(why)) => {
                    refused.insert(path.clone(), why);
                    None
                }
                row => row?,
            });
        }
        Ok(Table {
            paths: self.paths,
            seen: Arc::new(seen),
            refused: Arc::new(refused),
        })
    }
}

pub(super) fn look(root: &Path, exclude: &BTreeSet<String>, until: Instant) -> Look {
    Look {
        root: root.into(),
        exclude: exclude.clone(),
        quiet: quiet_before(now()),
        until,
    }
}

fn now() -> SystemTime {
    #[cfg(test)]
    return SystemTime::now() + super::tests::AHEAD.get();
    #[cfg(not(test))]
    SystemTime::now()
}

/// Looks at every file of `list`. `was` saves reading a file whose stamps still vouch.
pub(super) fn scan(
    look: Look,
    list: &mut List,
    was: &Table,
    scopes: Option<Arc<crate::declared::Scopes>>,
) -> Result<Scan, Stop> {
    #[cfg(test)]
    super::tests::after_git_lists();
    let vouched = list.vouched(&look, was)?;
    let paths = Arc::new(std::mem::take(&mut list.paths));
    let refused = std::mem::take(&mut list.refused);
    let (until, listed, known) = (look.until, Arc::clone(&paths), was.clone());
    let untracked = Arc::clone(&list.trees[0].untracked);
    let places = Arc::new((0..paths.len()).collect());
    let racy_files = Arc::new(AtomicUsize::new(0));
    let racy_bytes = Arc::new(AtomicU64::new(0));
    let rows = each(places, until, move |&at: &usize| {
        let path = &listed[at];
        let hint = known.near(at, path).and_then(|at| known.seen[at]);
        if let Some(why) = refused.get(path) {
            return Err(Stop::Refused(why.clone()));
        }
        // Keep names for the read watch, but never manufacture a digest for omitted bytes.
        let needs = |scope: &Arc<crate::declared::Scopes>| {
            scope.needs(Path::new(path), Tracking::of(untracked.contains(path)))
        };
        if scopes.as_ref().is_some_and(|scope| !needs(scope)) {
            let full = look.root.join(path);
            if let Ok(meta) = std::fs::symlink_metadata(&full)
                && meta.is_file()
                && !file::is_link(&meta)
            {
                let omitted = inspect_omitted(&look, path, &full, &meta, &racy_files, &racy_bytes);
                return Ok((None, false, Some(omitted)));
            }
            // A symlink has separate identity and destination stamps. Leave it to
            // the regular link reader. The observer watches the physical path.
        }
        let (seen, fresh) = row(&look, path, hint, vouched.get(path))?;
        Ok((seen, fresh, None))
    });
    let (mut read, mut stale) = (0, 0);
    let mut omitted_hash = Some(Sha256::new());
    let mut collected = Vec::with_capacity(rows.len());
    for (path, row) in paths.iter().zip(rows) {
        let (seen, fresh, omitted) = match row {
            Some(Ok(triple)) => triple,
            Some(Err(err)) => {
                collected.push(Err(err));
                continue;
            }
            None => {
                collected.push(Err(Stop::Late));
                continue;
            }
        };
        read += usize::from(fresh);
        stale += usize::from(fresh && seen.is_some_and(|seen| seen.quiet));
        if let Some(omitted) = omitted {
            fold_omitted(&mut omitted_hash, path, omitted);
        }
        collected.push(Ok(seen));
    }
    Ok(Scan {
        rows: collected,
        paths,
        read,
        stale,
        omitted: omitted_hash.map(|hash| hash.finalize().into()),
    })
}

fn inspect_omitted(
    look: &Look,
    path: &str,
    full: &Path,
    meta: &std::fs::Metadata,
    racy_files: &AtomicUsize,
    racy_bytes: &AtomicU64,
) -> OmittedRow {
    let stamp = OmittedStamp::from_meta(meta);
    if stamp.quiet(look.quiet) {
        return OmittedRow::Quiet(stamp);
    }
    // Check forbidden paths before any ancestor walk or open.
    let rel = Path::new(path);
    if forbidden(rel) {
        return OmittedRow::Unprovable;
    }
    if racy_files.fetch_add(1, Ordering::Relaxed) >= MAX_RACY_OMITTED_FILES {
        return OmittedRow::Unprovable;
    }
    let size = meta.len();
    if size > MAX_RACY_OMITTED_BYTES
        || racy_bytes.fetch_add(size, Ordering::Relaxed) + size > MAX_RACY_OMITTED_BYTES
    {
        return OmittedRow::Unprovable;
    }
    // Verify plain non-link ancestors before opening.
    let Ok(Some(checked)) = inspect::metadata(&look.root, rel) else {
        return OmittedRow::Unprovable;
    };
    if !checked.is_file() || file::is_link(&checked) {
        return OmittedRow::Unprovable;
    }
    match hash_racy_omitted(full, look.until) {
        Some((opened_stamp, digest)) => OmittedRow::Racy(opened_stamp, digest),
        None => OmittedRow::Unprovable,
    }
}

fn hash_racy_omitted(full: &Path, until: Instant) -> Option<(OmittedStamp, [u8; 32])> {
    let mut opened = regular::open(full).ok()??;
    let before = Stamp::of(&opened).ok()?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 16 << 10];
    loop {
        if Instant::now() >= until {
            return None;
        }
        match opened.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hash.update(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    let after_meta = opened.metadata().ok()?;
    let after = Stamp::of(&opened).ok()?;
    (before == after).then(|| (OmittedStamp::from_meta(&after_meta), hash.finalize().into()))
}

fn fold_omitted(hash: &mut Option<Sha256>, path: &str, row: OmittedRow) {
    let Some(h) = hash.as_mut() else {
        return;
    };
    match row {
        OmittedRow::Quiet(stamp) => {
            feed(h, b"q", path.as_bytes());
            stamp.feed_into(h);
        }
        OmittedRow::Racy(stamp, digest) => {
            feed(h, b"r", path.as_bytes());
            stamp.feed_into(h);
            h.update(digest);
        }
        OmittedRow::Unprovable => {
            *hash = None;
        }
    }
}

/// What is at `path` now, the file Git vouches for if it does, and whether the look read it. `hint`
/// saves the read while its stamps vouch.
fn row(
    look: &Look,
    path: &str,
    hint: Option<Seen>,
    vouched: Option<&Seen>,
) -> Result<(Option<Seen>, bool), Stop> {
    let found = match vouched {
        Some(seen) => *seen,
        None => look.at(path, hint.as_ref())?,
    };
    let read = matches!(found.kind, Kind::File | Kind::Link)
        && !hint.is_some_and(|hint| hint.quiet && hint.same(&found));
    let lifted = found.kind == Kind::Private && excluded(&look.exclude, path.as_ref());
    Ok(((!lifted).then_some(found), read))
}

/// The rows of `table`, a finished look's, with each path that `scopes` needs and the look left
/// out looked at now. `was` saves reading a file whose stamps still vouch. Git is not asked again:
/// the paths are the look's, and a path it refused stays refused. A credential file has its row
/// already, because every scope needs one. `untracked` is the look's own answer from Git, so a
/// path counts here as it did in the look.
pub(super) fn widen(
    look: Look,
    table: &Table,
    was: &Table,
    scopes: &crate::declared::Scopes,
    untracked: &BTreeSet<String>,
) -> Scan {
    let left_out = |(at, (path, seen)): (usize, (&str, Option<Seen>))| {
        let wanted = seen.is_none() && !table.refused.contains_key(path);
        let tracking = Tracking::of(untracked.contains(path));
        (wanted && scopes.needs(Path::new(path), tracking)).then_some(at)
    };
    let places: Arc<Vec<usize>> = Arc::new(table.rows().enumerate().filter_map(left_out).collect());
    let (until, paths, known) = (look.until, Arc::clone(&table.paths), was.clone());
    let found = each(Arc::clone(&places), until, move |&at: &usize| {
        let path = &paths[at];
        let hint = known.near(at, path).and_then(|at| known.seen[at]);
        row(&look, path, hint, None)
    });
    let refused = |path: &str| table.refused.get(path).cloned().map(Stop::Refused);
    let rows = table
        .rows()
        .map(|(path, seen)| refused(path).map_or(Ok(seen), Err));
    let mut rows: Vec<_> = rows.collect();
    let (mut read, mut stale) = (0, 0);
    for (&at, answer) in places.iter().zip(found) {
        rows[at] = answer.unwrap_or(Err(Stop::Late)).map(|(seen, fresh)| {
            read += usize::from(fresh);
            stale += usize::from(fresh && seen.is_some_and(|seen| seen.quiet));
            seen
        });
    }
    Scan {
        paths: Arc::clone(&table.paths),
        rows,
        read,
        stale,
        omitted: None,
    }
}
