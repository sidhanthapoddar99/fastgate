//! The targets a change reaches through files Git never lists. Git's changes name no ignored file,
//! so each target whose pass counts one is looked up when that file may have changed. The cost
//! follows the targets that have a record: one read of the checkout's records, and one look at
//! each file a record names. A target with no record costs nothing, unless its config names
//! ignored files, which are always looked up because a new one may count.

use fastgate_cache::ordinary::Results;
use fastgate_cache::ordinary::learned::{Learned, Records};
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Changes, Reason, Unseen, Why};
use std::path::Path;

/// Each target and the reason a file Git never lists gives to look it up.
pub(crate) fn unseen(loaded: &Loaded, repo: &Repo, changes: &Changes) -> Vec<(String, Reason)> {
    let mut found = declared(loaded);
    let records = records(loaded, repo);
    if records.is_empty() {
        return found;
    }
    let from_top = from_top(repo, changes);
    let redactor = std::cell::OnceCell::new();
    for (target, learned) in records.iter() {
        if found.iter().any(|(name, _)| name == target) {
            continue;
        }
        let reach = || in_reach(loaded, target, learned, &changes.paths);
        let reason = learned
            .moved(&repo.top)
            .next()
            .map(|path| (path, Unseen::Moved))
            .or_else(|| {
                learned
                    .behind_link(&from_top)
                    .map(|path| (Some(path), Unseen::Linked))
            })
            .or_else(|| reach().map(|(path, by)| (Some(path), by)));
        if let Some((path, by)) = reason {
            let why = Why::Unseen { by };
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
    found
}

/// The targets whose config names ignored files, for themselves or for the whole project.
fn declared(loaded: &Loaded) -> Vec<(String, Reason)> {
    let every = !loaded.project.cache.include_ignored.is_empty();
    let names = |name: &&String| {
        let own = loaded.project.target.get(*name);
        every || own.is_some_and(|target| !target.value.include_ignored.is_empty())
    };
    let reason = || Reason {
        path: None,
        why: Why::Unseen {
            by: Unseen::Declared,
        },
    };
    let targets = loaded.config.model.targets.keys().filter(names);
    targets.map(|name| (name.clone(), reason())).collect()
}

/// The checkout's records, or none when there is no home, no store or no record yet. A home that
/// is not there is not made.
fn records(loaded: &Loaded, repo: &Repo) -> Records {
    let read = || {
        let located = fastgate_store::locate().ok()?;
        if !located.path.join(fastgate_store::VERSION_FILE).is_file() {
            return None;
        }
        let home = fastgate_store::Home::open(&located).ok()?;
        let common = || Ok(repo.common_dir()?);
        let project = crate::runview::project_id_with(loaded, common).ok()?;
        Some(Results::read_learned(&home, &project, &loaded.root))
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
/// listed file there. A target with no boundary reaches the whole project.
fn in_reach<'a>(
    loaded: &Loaded,
    target: &str,
    learned: &Learned,
    changed: &'a [String],
) -> Option<(&'a str, Unseen)> {
    if !learned.reach {
        return None;
    }
    let bounded = loaded
        .project
        .target
        .get(target)
        .is_some_and(|t| t.value.boundary.is_some());
    let scope = bounded
        .then(|| Scope::new(&loaded.project, target).ok())
        .flatten();
    let reaches = |path: &&String| scope.as_ref().is_none_or(|scope| scope.reaches(path));
    changed
        .iter()
        .find(reaches)
        .map(|path| (path.as_str(), Unseen::Reach))
}
