//! The targets a change reaches through files Git never lists. Git's changes name no ignored file,
//! so each target whose pass counts one is looked up when that file may have changed. The cost
//! follows the targets that have a record: one read of it, and one look at each file it names. A
//! target with no record costs nothing, unless its config names ignored files, which are always
//! looked up because a new one may count. One whose record cannot be read is looked up too.

use fastgate_cache::files::ignored::{Counted, Recheck};
use fastgate_cache::ordinary::counted::Record;
use fastgate_cache::ordinary::{Results, Stored};
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::config::{Loaded, Reopens};
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Changes, Pattern, Unseen};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::Path;
use told::Found;
pub(crate) use told::Seen;

pub(crate) mod told;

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

/// The targets that a file Git never lists gives a reason to look up, and those whose records show
/// no change, together with what this process was told when it started. With [`Settle::Save`], a
/// recorded file that moved but holds the recorded content selects nothing, and the record keeps
/// its revision now, so later looks read it no more.
pub(crate) fn unseen(
    loaded: &Loaded,
    candidates: &Candidates<'_>,
    changes: &Changes,
    settle: Settle,
) -> Seen {
    told::with(|| look(loaded, candidates, changes, settle))
}

fn look(loaded: &Loaded, candidates: &Candidates<'_>, changes: &Changes, settle: Settle) -> Seen {
    let repo = candidates.repo;
    let store = store(loaded, repo);
    let records = records(loaded, store.as_ref());
    let mut seen = Seen {
        found: declared(loaded, candidates, &records),
        ..Seen::default()
    };
    let from_top = from_top(repo, changes);
    if let Some(store) = store.as_ref().filter(|_| !from_top.is_empty()) {
        let built = compiled(store, &from_top, &seen);
        seen.found.extend(built);
    }
    seen = seen.and(unowned(loaded, candidates, changes));
    let Some(store) = store.filter(|_| !records.is_empty()) else {
        return seen;
    };
    let redactor = OnceCell::new();
    // A plan reads no file, because it could not keep what it found out.
    let save = settle == Settle::Save;
    let recheck = Recheck::new(&repo.top, &loaded.project.fastignore, save);
    for (target, record) in &records {
        if seen.finds(target) {
            continue;
        }
        let refresh = |was: Option<&Record>, counted| {
            if save {
                store.refresh_counted((&loaded.root, target), was, counted);
            }
        };
        let listed = |counted: &Counted| {
            let linked = counted.behind_link(&from_top);
            linked
                .map(|path| (path, Unseen::Linked))
                .or_else(|| in_reach(loaded, target, counted, &changes.paths))
        };
        let reason = reason(record.as_ref(), &recheck, refresh, listed);
        if let Some((path, by)) = reason {
            let shown = path.and_then(|name| {
                redactor
                    .get_or_init(|| fastgate_run::session::run_redactor(&loaded.config, None))
                    .visible_ignored(Path::new(name))
            });
            seen.found.push(Found {
                target: (*target).to_owned(),
                path: shown,
                by,
                kept_by: None,
            });
        } else {
            seen.settled.insert((*target).to_owned());
        }
    }
    seen
}

/// Why a target with this record is looked up, with the path when there is one to show: a file it
/// counts is not as it was, or `listed` finds one that Git names. With no list, any file may have
/// changed. `refresh` keeps what the look found out, and marks a record that cannot be read, so
/// that the pass found by the target's key replaces it.
fn reason<'a>(
    record: Option<&'a Record>,
    look: &Recheck,
    refresh: impl Fn(Option<&Record>, Option<Counted>),
    listed: impl Fn(&Counted) -> Option<(&'a str, Unseen)>,
) -> Option<(Option<&'a str>, Unseen)> {
    let unknown = Some((None, Unseen::Moved));
    let Some(record) = record else {
        refresh(None, None);
        return unknown;
    };
    let Some(counted) = record.counted() else {
        return unknown;
    };
    let (moved, fresh) = counted.moved(look);
    if fresh.is_some() {
        refresh(Some(record), fresh);
    }
    match moved {
        Some(path) => Some((path, Unseen::Moved)),
        None => listed(counted).map(|(path, by)| (Some(path), by)),
    }
}

/// The targets that count a changed path by a link that Git tracks, or because every target does.
pub(crate) fn unowned(loaded: &Loaded, candidates: &Candidates<'_>, changes: &Changes) -> Seen {
    let repo = candidates.repo;
    let changed = &from_top(repo, changes);
    let own = |path: &str| path.strip_prefix(repo.prefix.as_str()).map(str::to_owned);
    let untracked = |path: &str| own(path).is_some_and(|own| changes.untracked.contains(&own));
    let links = candidates.links;
    let found = fastgate_cache::declared::unowned(loaded, repo, links, changed, untracked);
    let found = found.into_iter().map(|(target, (path, by))| Found {
        target,
        path: Some(own(path).unwrap_or_else(|| path.to_owned())),
        by,
        kept_by: None,
    });
    Seen {
        found: found.collect(),
        ..Seen::default()
    }
}

/// The targets a build of which read a changed path that the config does not count for them, as the
/// project's list has it, less those `found` already.
fn compiled(store: &Results, changed: &[String], seen: &Seen) -> Vec<Found> {
    let list = store.compiled();
    let targets = list.iter().filter(|(target, _)| !seen.finds(target));
    let picked = targets.filter_map(|(target, _)| {
        Some(Found {
            target: target.to_owned(),
            path: Some(list.first(target, changed)?.to_owned()),
            by: Unseen::Compiled,
            kept_by: None,
        })
    });
    picked.collect()
}

/// The targets whose config spells a path into ignored files, for themselves or for the whole
/// project. A file that appears where Git ignores it, with no change Git sees, is no ordinary
/// edit: a target is looked up for one only where a read or a boundary `include` names a path
/// into an ignored folder. A wildcard that only reaches one, such as `web/**` over an install,
/// looks nothing up, and the target's key still catches the file on its next run. A `.fastignore`
/// `!` line spells the ignored files it keeps, so it looks up the targets that may read them.
fn declared(loaded: &Loaded, candidates: &Candidates<'_>, records: &Records<'_>) -> Vec<Found> {
    let repo = candidates.repo;
    let kept = Kept::new(loaded, candidates);
    let spells = |name: &str| {
        let globs = spelled_inputs(loaded, name);
        if globs.is_empty() {
            return false;
        }
        // A literal input already in the pass has its own revision check below.
        // A glob can acquire a new ignored file without Git naming a change.
        let recorded = records
            .get(name)
            .and_then(|record| record.as_ref()?.counted());
        let known =
            |p: &Pattern| recorded.is_some_and(|r| r.holds(&format!("{}{}", repo.prefix, p.glob)));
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
    let found = targets.filter_map(|name| {
        Some(Found {
            target: name.clone(),
            path: None,
            by: Unseen::Declared,
            kept_by: declares(name)?,
        })
    });
    found.collect()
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
    /// boundaries reach, or where a glob that leads to it can match. `Some(None)` names no line:
    /// Git's listing failed.
    fn line(&self, target: &str) -> Option<Option<Pattern>> {
        let Some(lines) = &self.lines else {
            return Some(None);
        };
        if lines.is_empty() {
            return None;
        }
        let scope = scope(self.loaded, target);
        let (model, leads) = (self.loaded.compiled.model(), self.loaded.compiled.leads());
        let led = leads.to(target);
        let rules = led.iter().flat_map(|led| &led.rules);
        let rules = rules.flat_map(|rule| &model.rules[*rule].paths);
        let globs = led.iter().flat_map(|led| led.named()).chain(rules);
        let globs: Vec<_> = globs.cloned().collect();
        let holds = |base: &Path| {
            let Some(base) = fastgate_base::path::slashes(base).filter(|b| !b.is_empty()) else {
                return true;
            };
            scope.as_ref().is_none_or(|scope| scope.reaches(&base))
                || fastgate_cache::declared::may_read_ignored(&globs, &[format!("{base}/")])
        };
        let line = lines.iter().find(|line| holds(line.base))?;
        let at = fastgate_diag::Location::file(line.file).at(line.line, 1);
        Some(Some(Pattern {
            glob: line.text.to_owned(),
            source: at,
        }))
    }
}

/// The project's store, or none when there is no home or no store yet. A home that is not there is
/// not made.
fn store(loaded: &Loaded, repo: &Repo) -> Option<Results> {
    let located = fastgate_store::locate().ok()?;
    if !located.path.join(fastgate_store::VERSION_FILE).is_file() {
        return None;
    }
    let home = fastgate_store::Home::open(&located).ok()?;
    let common = || Ok(repo.common_dir()?);
    let project = crate::runview::project_id_with(loaded, common).ok()?;
    Results::open_read_only(&home, &project).ok()
}

/// What the last pass of each target counts that Git does not list. `None` for a record that
/// cannot be read, and no entry for a target that has none.
type Records<'a> = BTreeMap<&'a str, Option<Record>>;

fn records<'a>(loaded: &'a Loaded, store: Option<&Results>) -> Records<'a> {
    let targets = loaded.config.model.targets.keys();
    let read = targets.filter_map(|target| match store?.counted(&loaded.root, target) {
        Stored::Nothing => None,
        Stored::Kept(record) => Some((target.as_str(), Some(record))),
        Stored::Unreadable => Some((target.as_str(), None)),
    });
    read.collect()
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
    counted: &Counted,
    changed: &'a [String],
) -> Option<(&'a str, Unseen)> {
    if !counted.reach {
        return None;
    }
    let scope = scope(loaded, target);
    let reaches = |path: &&String| scope.as_ref().is_none_or(|scope| scope.reaches(path));
    changed
        .iter()
        .find(reaches)
        .map(|path| (path.as_str(), Unseen::Reach))
}

/// The globs that can spell a path into ignored files for `target`: what it reads or writes again
/// itself, because the selection finds the rest by another target, and the `include` entries of its
/// boundaries, which a pass counts wherever Git ignores the path.
fn spelled_inputs(loaded: &Loaded, target: &str) -> Vec<Pattern> {
    let own = loaded.config.model.targets[target].inputs();
    let mut globs: Vec<_> = own.cloned().collect();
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
