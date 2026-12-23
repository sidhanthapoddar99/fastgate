//! One pass over a checkout: what is at each path that Git lists.

use super::Stop;
use super::list::List;
use super::owners::Owners;
use super::pool::each;
use super::seen::{Kind, Look, Seen};
use super::stamp::quiet_before;
use crate::declared::Scopes;
use crate::outputs::excluded;
use fastgate_workspace::boundary::Tracking;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Instant, SystemTime};

/// What a look found at each path.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Table {
    /// Sorted.
    pub(super) paths: Arc<Vec<String>>,
    /// `None` for an omitted file, an excluded credential or a refused look.
    pub(super) seen: Arc<Vec<Option<Seen>>>,
    /// Why nothing stands for a listed path, such as a link to a folder outside the checkout.
    pub(super) refused: Arc<BTreeMap<String, String>>,
    /// Whether any non-refused row was left unhashed (omitted by scope or lifted excluded private).
    pub(super) has_omitted: bool,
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
}

impl Scan {
    /// The whole answer, or why there is none. A path that nothing can stand for stops only those
    /// who need it.
    pub(super) fn finish(self) -> Result<Table, Stop> {
        let mut refused = BTreeMap::new();
        let mut seen = Vec::with_capacity(self.rows.len());
        let mut has_omitted = false;
        for (path, row) in self.paths.iter().zip(self.rows) {
            seen.push(match row {
                Err(Stop::Refused(why)) => {
                    refused.insert(path.clone(), why);
                    None
                }
                row => {
                    let item = row?;
                    if item.is_none() {
                        has_omitted = true;
                    }
                    item
                }
            });
        }
        Ok(Table {
            paths: self.paths,
            seen: Arc::new(seen),
            refused: Arc::new(refused),
            has_omitted,
        })
    }
}

pub(super) fn look(
    root: &Path,
    exclude: &fastgate_workspace::config::FastIgnore,
    until: Instant,
) -> Look {
    Look {
        root: root.into(),
        exclude: exclude.clone(),
        quiet: quiet_before(now()),
        #[cfg(test)]
        hashed: super::tests::HASHED.with(Arc::clone),
        until,
        observed: None,
        first: false,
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
    (scopes, earlier): (Option<Arc<Scopes>>, Option<&Arc<Owners>>),
) -> Result<(Scan, OnceLock<Arc<Owners>>), Stop> {
    #[cfg(test)]
    super::tests::after_git_lists();
    let _timer = fastgate_base::trace::span("cache_checkout_stamps");
    let vouched = list.vouched(&look, was)?;
    let paths = Arc::new(std::mem::take(&mut list.paths));
    let refused = std::mem::take(&mut list.refused);
    let (until, listed, known) = (look.until, Arc::clone(&paths), was.clone());
    let untracked = Arc::clone(&list.trees[0].untracked);
    let owned = scopes.as_ref().map(|scopes| scopes.owned());
    let owners = match owned.filter(|owned| !owned.nothing()) {
        Some(owned) => Some(Owners::of(
            (owned.compiled(), owned.prefix()),
            (&paths, &untracked),
            earlier,
            until,
        )?),
        None => None,
    };
    let given = scopes.as_ref().zip(owners.as_ref());
    let given = given.map(|(scopes, owners)| owners.given(scopes.owned()));
    let kept = owners.map(OnceLock::from).unwrap_or_default();
    let places = Arc::new((0..paths.len()).collect());
    let rows = each(places, until, move |&at: &usize| {
        let path = &listed[at];
        let hint = known.near(at, path).and_then(|at| known.seen[at]);
        if let Some(why) = refused.get(path) {
            return Err(Stop::Refused(why.clone()));
        }
        // Keep names for the read watch, but never manufacture a digest for omitted bytes.
        let needs = |scope: &Arc<Scopes>| {
            given.as_ref().is_some_and(|given| given(at))
                || scope.needs(Path::new(path), Tracking::of(untracked.contains(path)))
        };
        if scopes.as_ref().is_some_and(|scope| !needs(scope)) {
            let full = look.root.join(path);
            if std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_file()) {
                return Ok((None, false));
            }
            // A symlink has separate identity and destination stamps. Leave it to
            // the regular link reader. The observer watches the physical path.
        }
        row(&look, path, hint, vouched.get(path))
    });
    let (mut read, mut stale) = (0, 0);
    let rows = rows.into_iter().map(|row| {
        let (seen, fresh) = row.unwrap_or(Err(Stop::Late))?;
        read += usize::from(fresh);
        stale += usize::from(fresh && seen.is_some_and(|seen| seen.quiet));
        Ok(seen)
    });
    let scan = Scan {
        rows: rows.collect(),
        paths,
        read,
        stale,
    };
    Ok((scan, kept))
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

/// The rows of `table`, a finished look's, with each path that the look left out and that `needs`
/// accepts, by its place in the list and its name, looked at now. `was` saves reading a file whose
/// stamps still vouch. Git is not asked again: the paths are the look's, and a path it refused
/// stays refused. A credential file has its row already, because every scope needs one.
pub(super) fn widen(
    look: Look,
    table: &Table,
    was: &Table,
    needs: &dyn Fn(usize, &str) -> bool,
) -> Scan {
    let _timer = fastgate_base::trace::span("cache_checkout_stamps");
    let left_out = |(at, (path, seen)): (usize, (&str, Option<Seen>))| {
        let wanted = seen.is_none() && !table.refused.contains_key(path);
        (wanted && needs(at, path)).then_some(at)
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
    }
}
