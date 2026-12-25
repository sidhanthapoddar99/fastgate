//! The targets a change reaches through files Git never lists. Git's changes name no ignored file,
//! so each target whose pass counts one is looked up when that file may have changed. The cost
//! follows the targets that have a record: one read of it, and one look at each file it names. A
//! target with no record costs nothing, unless its config names ignored files, which are always
//! looked up because a new one may count. One whose record cannot be read is looked up too.

use fastgate_cache::files::ignored::{Counted, Recheck};
use fastgate_cache::ordinary::Results;
use fastgate_cache::ordinary::counted::Record;
use fastgate_workspace::boundary::{Scope, includes};
use fastgate_workspace::config::{Loaded, Reopens};
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Changes, Pattern, Unseen};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::Path;
use told::Found;
pub(crate) use told::{Seen, Sight};

mod built;
mod not_green;
mod told;

/// Both declared reads and step inputs use the same Git listing, only when needed.
pub(crate) struct Candidates<'a> {
    repo: &'a Repo,
    /// The links that Git lists and that are no change.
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

/// The targets that a file Git never lists gives a reason to look up, and those whose records show no
/// change. For a gate also those that are not green in this checkout.
pub(crate) fn unseen(
    loaded: &Loaded,
    candidates: &Candidates<'_>,
    changes: &Changes,
    sight: Sight<'_>,
) -> Seen {
    let store = || crate::runview::kept_results(loaded, Some(candidates.repo));
    let look = |save| changed(loaded, candidates, changes, (store(), save));
    match sight {
        Sight::ReadOnly => look(false),
        Sight::Save(None) => look(true),
        Sight::Save(Some(first)) => first.clone().and(look(true)),
        Sight::Gate => {
            let known = store().map(|store| not_green::Known::read(loaded, &store));
            // Beside any other reason, so the gate can tell a failure that its change can have caused.
            let (mut seen, known) = (look(true), known.unwrap_or_default());
            seen.found.extend(known.found);
            seen.packages = known.packages;
            seen
        }
        Sight::Told(seen) => seen.clone(),
    }
}

/// The targets that count a file which Git never lists and that may have changed.
fn changed(
    loaded: &Loaded,
    candidates: &Candidates<'_>,
    changes: &Changes,
    (store, save): (Option<Results>, bool),
) -> Seen {
    let repo = candidates.repo;
    let records = records(loaded, store.as_ref());
    let mut seen = Seen {
        found: declared(loaded, candidates, &records),
        ..Seen::default()
    };
    let from_top = from_top(repo, changes);
    if let Some(store) = store.as_ref().filter(|_| !from_top.is_empty()) {
        let built = built::on_list((loaded, repo), store, &from_top, &seen);
        seen.found.extend(built);
    }
    seen = seen.and(unowned(loaded, candidates, changes, &records));
    let Some(store) = store.filter(|_| !records.is_empty()) else {
        return seen;
    };
    let redactor = OnceCell::new();
    let recheck = Recheck::new(&repo.top, &loaded.project.fastignore, save);
    for (target, record) in &records {
        if seen.finds(target) {
            continue;
        }
        let by_list = |counted| by_list(loaded, target, counted, (&from_top, changes));
        let reason = match &record.counted {
            // With no list, any file may have changed.
            None => Some((None, Unseen::Moved)),
            Some(counted) => {
                let (moved, fresh) = counted.moved(&recheck);
                if save {
                    let found = (moved.is_some(), fresh);
                    store.refresh_counted((&loaded.root, target), record, found);
                }
                let moved = moved.map(|path| (path, Unseen::Moved));
                moved.or_else(|| by_list(counted).map(|(path, by)| (Some(path), by)))
            }
        };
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
        } else if !spells(candidates, Some(record), of_others(loaded, target)) {
            seen.settled.insert((*target).to_owned());
        }
    }
    seen
}

/// The targets that count one of the listed files `changes`, by the records of their passes or
/// because the config leads there in no other way. It looks at no file, so what Git ignores and
/// what the config leaves unsure finds nothing here.
pub(crate) fn listed(loaded: &Loaded, candidates: &Candidates<'_>, changes: &Changes) -> Seen {
    let repo = candidates.repo;
    let from_top = from_top(repo, changes);
    let store = crate::runview::kept_results(loaded, Some(repo));
    let built = store.as_ref();
    let built =
        built.map(|store| built::on_list((loaded, repo), store, &from_top, &Seen::default()));
    let mut seen = Seen {
        found: built.unwrap_or_default(),
        ..Seen::default()
    };
    let records = records(loaded, store.as_ref());
    seen = seen.and(unowned(loaded, candidates, changes, &records));
    for (target, record) in &records {
        let found = match &record.counted {
            _ if seen.finds(target) => None,
            // With no list, any file may count.
            None => Some((None, Unseen::Moved)),
            Some(counted) => by_list(loaded, target, counted, (&from_top, changes))
                .map(|(path, by)| (Some(path.to_owned()), by)),
        };
        seen.found.extend(found.map(|(path, by)| Found {
            target: (*target).to_owned(),
            path,
            by,
            kept_by: None,
        }));
    }
    seen
}

/// The first of the changed paths, which `from_top` names from the checkout's top, that the pass
/// of `target` counts by a link that it follows or by its reach.
fn by_list<'c>(
    loaded: &Loaded,
    target: &str,
    counted: &'c Counted,
    (from_top, changes): (&'c [String], &'c Changes),
) -> Option<(&'c str, Unseen)> {
    let linked = counted.behind_link(from_top);
    linked
        .map(|path| (path, Unseen::Linked))
        .or_else(|| in_reach(loaded, target, counted, &changes.paths))
}

/// The targets that count a changed path by a link that Git tracks, or because every target does.
fn unowned(
    loaded: &Loaded,
    candidates: &Candidates<'_>,
    changes: &Changes,
    records: &Records<'_>,
) -> Seen {
    let repo = candidates.repo;
    let changed = &from_top(repo, changes);
    let own = |path: &str| path.strip_prefix(repo.prefix.as_str()).map(str::to_owned);
    let untracked = |path: &str| own(path).is_some_and(|own| changes.untracked.contains(&own));
    let links = candidates.links;
    let counted = |target: &str| records.get(target)?.counted.as_ref();
    let whole = |target: &str| counted(target).is_some_and(|counted| counted.reach);
    let found = fastgate_cache::declared::unowned(loaded, repo, links, changed, untracked, whole);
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

/// The targets whose config spells a path into ignored files, for themselves or for the whole
/// project. A file that appears where Git ignores it, with no change Git sees, is no ordinary
/// edit: a target is looked up for one only where a read or a boundary `include` names a path
/// into an ignored folder. A wildcard that only reaches one, such as `web/**` over an install,
/// looks nothing up, and the target's key still catches the file on its next run. A `.fastignore`
/// `!` line spells the ignored files it keeps, so it looks up the targets that may read them.
fn declared(loaded: &Loaded, candidates: &Candidates<'_>, records: &Records<'_>) -> Vec<Found> {
    let kept = Kept::new(loaded, candidates);
    let spells = |name: &str| {
        let mut globs: Vec<_> = own(loaded, name).cloned().collect();
        if scope(loaded, name).is_some() {
            let file = Path::new(fastgate_base::config_files::OLD_MAIN);
            let includes = includes(&loaded.project, &loaded.compiled, name).into_iter();
            globs.extend(includes.map(|glob| Pattern::in_file(glob, file)));
        }
        spells(candidates, records.get(name), globs)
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

/// The record of each target that passed in this checkout.
type Records<'a> = BTreeMap<&'a str, Record>;

fn records<'a>(loaded: &'a Loaded, store: Option<&Results>) -> Records<'a> {
    let targets = loaded.config.model.targets.keys();
    let read = |target: &'a String| Some((target.as_str(), store?.counted(&loaded.root, target)?));
    targets.filter_map(read).collect()
}

/// The changed paths relative to the checkout's top, where a record's paths begin.
pub(super) fn from_top(repo: &Repo, changes: &Changes) -> Vec<String> {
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

/// Whether one of `globs` spells a path into ignored files that the pass of `record` does not
/// hold. A literal input already in the pass has a revision check of its own. A glob can acquire a
/// new ignored file without Git naming a change.
fn spells(candidates: &Candidates<'_>, record: Option<&Record>, mut globs: Vec<Pattern>) -> bool {
    if let Some(counted) = record.and_then(|record| record.counted.as_ref()) {
        globs.retain(|p| !counted.holds(&format!("{}{}", candidates.repo.prefix, p.glob)));
    }
    if globs.is_empty() {
        return false;
    }
    let Some(entries) = candidates.ignored() else {
        return true;
    };
    fastgate_cache::declared::spells_ignored(&globs, entries)
}

/// What `target` reads or writes again itself.
fn own<'a>(loaded: &'a Loaded, target: &str) -> impl Iterator<Item = &'a Pattern> {
    loaded.config.model.targets[target].inputs()
}

/// What the key of `target` counts by the reads and rewrites of other units: those it covers or
/// follows, and the `parts` targets that run it.
fn of_others(loaded: &Loaded, target: &str) -> Vec<Pattern> {
    let leads = loaded.compiled.leads();
    let suites = leads.suites().iter().filter(|suite| suite.runs(target));
    let led = leads.to(target).into_iter().flat_map(|led| led.named());
    let all = led.chain(suites.flat_map(|suite| &suite.reads));
    all.filter(|glob| !own(loaded, target).any(|own| own == *glob))
        .cloned()
        .collect()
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
