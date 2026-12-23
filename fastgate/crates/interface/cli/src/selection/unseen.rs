//! The targets a change reaches through files Git never lists. Git's changes name no ignored file,
//! so each target whose pass counts one is looked up when that file may have changed. The cost
//! follows the targets that have a record: one read of the checkout's records, and one look at
//! each file a record names. A target with no record costs nothing, unless its config names
//! ignored files, which are always looked up because a new one may count.

use fastgate_cache::ordinary::Results;
use fastgate_cache::ordinary::learned::{Learned, Records};
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::config::{Loaded, Reopens};
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Changes, Pattern, Reason, Unseen, Why};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Both declared reads and step inputs use the same Git listing, only when needed.
pub(crate) struct Candidates<'a> {
    repo: &'a Repo,
    /// The links that Git tracks.
    links: &'a [String],
    ignored: OnceCell<Option<Vec<String>>>,
    members: OnceCell<Option<Vec<String>>>,
}

impl<'a> Candidates<'a> {
    pub(crate) fn new(repo: &'a Repo, links: &'a [String]) -> Self {
        Self {
            repo,
            links,
            ignored: OnceCell::new(),
            members: OnceCell::new(),
        }
    }

    pub(crate) fn repo(&self) -> &Repo {
        self.repo
    }

    fn ignored(&self) -> Option<&[String]> {
        self.ignored
            .get_or_init(|| self.repo.ignored_candidates().ok())
            .as_deref()
    }

    pub(super) fn step_entries(&self) -> Option<impl Iterator<Item = &String>> {
        let members = self
            .members
            .get_or_init(|| self.repo.unverified_members())
            .as_deref()?;
        Some(members.iter().chain(self.ignored()?))
    }
}

/// Whether a selection may save what it settles in the checkout's records: a command that runs
/// targets may, and `fastgate plan`, which only reads, may not.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settle {
    Save,
    ReadOnly,
}

/// Each target and the reason a file Git never lists gives to look it up. With [`Settle::Save`],
/// a recorded file that moved but holds the recorded content selects nothing, and the record
/// keeps its revision now, so later looks read it no more.
pub(crate) fn unseen(
    loaded: &Loaded,
    candidates: &Candidates<'_>,
    changes: &Changes,
    settle: Settle,
) -> Vec<(String, Reason)> {
    let repo = candidates.repo;
    let (store, records) = records(loaded, repo);
    let mut found = declared(loaded, candidates, &records);
    let from_top = from_top(repo, changes);
    let more = unowned(loaded, candidates, changes);
    if let Some(store) = store.as_ref().filter(|_| !from_top.is_empty()) {
        found.extend(compiled(loaded, store, &from_top, &found));
    }
    let known: BTreeSet<_> = found.iter().map(|(name, _)| name.clone()).collect();
    found.extend(more.into_iter().filter(|(name, _)| !known.contains(name)));
    if records.is_empty() {
        return found;
    }
    let redactor = std::cell::OnceCell::new();
    let mut settled = Vec::new();
    for (target, learned) in records.iter() {
        if found.iter().any(|(name, _)| name == target) {
            continue;
        }
        let reach = || in_reach(loaded, target, learned, &changes.paths);
        let moved = match settle {
            Settle::Save => {
                let (moved, fresh) = learned.settle(&repo.top);
                settled.extend(fresh.map(|fresh| (target, fresh)));
                moved
            }
            Settle::ReadOnly => learned.moved(&repo.top).next(),
        };
        let reason = moved
            .map(|path| (path, Unseen::Moved))
            .or_else(|| {
                learned
                    .behind_link(&from_top)
                    .map(|path| (Some(path), Unseen::Linked))
            })
            .or_else(|| reach().map(|(path, by)| (Some(path), by)));
        if let Some((path, by)) = reason {
            let why = Why::Unseen { by, kept_by: None };
            let reason = Reason {
                path: path.and_then(|name| {
                    redactor
                        .get_or_init(|| fastgate_run::session::run_redactor(&loaded.config, None))
                        .visible_ignored(Path::new(name))
                }),
                why,
            };
            found.push((target.to_owned(), reason));
        }
    }
    if let Some(store) = store {
        for (target, fresh) in settled {
            store.keep_learned(&loaded.root, target, fresh);
        }
    }
    found
}

/// The targets that count a changed path by a link that Git tracks, or because every target does.
pub(crate) fn unowned(
    loaded: &Loaded,
    candidates: &Candidates<'_>,
    changes: &Changes,
) -> Vec<(String, Reason)> {
    let repo = candidates.repo;
    let changed = &from_top(repo, changes);
    let own = |path: &str| path.strip_prefix(repo.prefix.as_str()).map(str::to_owned);
    let untracked = |path: &str| own(path).is_some_and(|own| changes.untracked.contains(&own));
    let links = candidates.links;
    let found = fastgate_cache::declared::unowned(loaded, repo, links, changed, untracked);
    let found = found.into_iter().map(|(name, (path, by))| {
        let path = Some(own(path).unwrap_or_else(|| path.to_owned()));
        let why = Why::Unseen { by, kept_by: None };
        (name, Reason { path, why })
    });
    found.collect()
}

/// The targets a build of which read a changed path that the config does not count for them, as the
/// project's list has it, less those `found` already.
fn compiled(
    loaded: &Loaded,
    store: &Results,
    changed: &[String],
    found: &[(String, Reason)],
) -> Vec<(String, Reason)> {
    let list = store.compiled();
    let mut picked = BTreeMap::new();
    for (target, _) in list.iter() {
        let Some(path) = list.first(target, changed) else {
            continue;
        };
        // A part that runs by name alone is run by the target it is a part of.
        for name in loaded.config.run_as(target) {
            if found.iter().all(|(known, _)| known != name) {
                let why = Why::Unseen {
                    by: Unseen::Compiled,
                    kept_by: None,
                };
                let path = Some(path.to_owned());
                picked.insert(name.to_owned(), Reason { path, why });
            }
        }
    }
    picked.into_iter().collect()
}

/// The targets whose config spells a path into ignored files, for themselves or for the whole
/// project. A file that appears where Git ignores it, with no change Git sees, is no ordinary
/// edit: a target is looked up for one only where a read or a boundary `include` names a path
/// into an ignored folder. A wildcard that only reaches one, such as `web/**` over an install,
/// looks nothing up, and the target's key still catches the file on its next run. A `.fastignore`
/// `!` line spells the ignored files it keeps, so it looks up the targets that may read them.
fn declared(
    loaded: &Loaded,
    candidates: &Candidates<'_>,
    records: &Records,
) -> Vec<(String, Reason)> {
    let repo = candidates.repo;
    let kept = Kept::new(loaded, candidates);
    let spells = |name: &str| {
        let globs = spelled_inputs(loaded, name);
        if globs.is_empty() {
            return false;
        }
        // A literal input already in the pass has its own revision check below.
        // A glob can acquire a new ignored file without Git naming a change.
        let recorded = records.get(name);
        let known = |p: &Pattern| {
            recorded.is_some_and(|r| r.named.contains_key(&format!("{}{}", repo.prefix, p.glob)))
        };
        if globs.iter().all(known) {
            return false;
        }
        let Some(entries) = candidates.ignored() else {
            return true;
        };
        fastgate_cache::declared::spells_ignored(&globs, entries)
    };
    let declares = |name: &str| match kept.line(name) {
        Some(kept_by) => Some(kept_by),
        None => spells(name).then_some(None),
    };
    let targets = loaded.config.model.targets.keys();
    let found = targets.filter_map(|name| declares(name).map(|kept_by| (name, kept_by)));
    found
        .map(|(name, kept_by)| {
            let by = Unseen::Declared;
            let why = Why::Unseen { by, kept_by };
            (name.clone(), Reason { path: None, why })
        })
        .collect()
}

/// The `.fastignore` lines that keep a file Git ignores, found once for every target.
struct Kept<'a> {
    loaded: &'a Loaded,
    /// None when Git could not list what it ignores, so any line may keep such a file.
    lines: Option<Vec<Reopens<'a>>>,
}

impl<'a> Kept<'a> {
    fn new(loaded: &'a Loaded, candidates: &Candidates<'_>) -> Self {
        let fastignore = &loaded.project.fastignore;
        let lines = match fastignore.has_exceptions() {
            false => Some(Vec::new()),
            true => candidates
                .ignored()
                .map(|entries| fastignore.reopens(entries)),
        };
        Self { loaded, lines }
    }

    /// The first line that keeps an ignored file where `target` may read it: below a folder its
    /// boundaries reach or its reads can match. `Some(None)` names no line: Git's listing failed.
    fn line(&self, target: &str) -> Option<Option<Pattern>> {
        let Some(lines) = &self.lines else {
            return Some(None);
        };
        if lines.is_empty() {
            return None;
        }
        let scope = scope(self.loaded, target);
        let reads = &self.loaded.config.model.targets[target].reads;
        let holds = |base: &Path| {
            let Some(base) = fastgate_base::path::slashes(base).filter(|b| !b.is_empty()) else {
                return true;
            };
            scope.as_ref().is_none_or(|scope| scope.reaches(&base))
                || fastgate_cache::declared::may_read_ignored(reads, &[format!("{base}/")])
        };
        let line = lines.iter().find(|line| holds(line.base))?;
        let at = fastgate_diag::Location::file(line.file).at(line.line, 1);
        Some(Some(Pattern {
            glob: line.text.to_owned(),
            source: at,
        }))
    }
}

/// The checkout's store and records, or none when there is no home, no store or no record yet.
/// A home that is not there is not made.
fn records(loaded: &Loaded, repo: &Repo) -> (Option<Results>, Records) {
    let read = || {
        let located = fastgate_store::locate().ok()?;
        if !located.path.join(fastgate_store::VERSION_FILE).is_file() {
            return None;
        }
        let home = fastgate_store::Home::open(&located).ok()?;
        let common = || Ok(repo.common_dir()?);
        let project = crate::runview::project_id_with(loaded, common).ok()?;
        let store = Results::open_read_only(&home, &project).ok()?;
        let records = store.learned(&loaded.root);
        Some((Some(store), records))
    };
    read().unwrap_or_default()
}

/// The changed paths relative to the checkout's top, where a record's paths begin.
fn from_top(repo: &Repo, changes: &Changes) -> Vec<String> {
    let inside = changes.paths.iter().filter_map(|path| {
        let path = Path::new(&repo.prefix).join(path);
        fastgate_base::path::slashes(&path)
    });
    inside.chain(changes.outside.iter().cloned()).collect()
}

/// The first changed path, relative to the project, in the reach of a pass that counts every
/// listed file there.
fn in_reach<'a>(
    loaded: &Loaded,
    target: &str,
    learned: &Learned,
    changed: &'a [String],
) -> Option<(&'a str, Unseen)> {
    if !learned.reach {
        return None;
    }
    let scope = scope(loaded, target);
    let reaches = |path: &&String| scope.as_ref().is_none_or(|scope| scope.reaches(path));
    changed
        .iter()
        .find(reaches)
        .map(|path| (path.as_str(), Unseen::Reach))
}

/// The globs that can spell a path into ignored files for `target`: its reads, and the `include`
/// entries of its boundaries, which a pass counts wherever Git ignores the path.
fn spelled_inputs(loaded: &Loaded, target: &str) -> Vec<Pattern> {
    let mut globs = loaded.config.model.targets[target].reads.clone();
    if let Some(scope) = scope(loaded, target) {
        let file = Path::new(fastgate_workspace::config::PROJECT_FILE);
        let includes = scope.include_globs();
        globs.extend(includes.map(|glob| Pattern::in_file(glob.to_owned(), file)));
    }
    globs
}

/// The boundaries a target reaches, or none when it reaches the whole project: it has no boundary,
/// or its boundaries could not be read.
fn scope(loaded: &Loaded, target: &str) -> Option<Scope> {
    let bounded = loaded
        .project
        .target
        .get(target)
        .is_some_and(|t| t.value.boundary.is_some());
    bounded
        .then(|| Scope::new(&loaded.project, target).ok())
        .flatten()
}
