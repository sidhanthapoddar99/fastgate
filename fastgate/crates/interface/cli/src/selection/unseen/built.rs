//! What the builds and the type checks of this project read, as its list has it.

use super::Found;
use super::told::Seen;
use fastgate_cache::ordinary::Results;
use fastgate_workspace::boundary::Owners;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Rung, Unseen};
use std::cell::OnceCell;

/// The targets a build of which read a changed path that the config does not count for them, as the
/// project's list has it, less those `found` already. A type check may take whole folders, so it is
/// asked too for a file that no boundary has, beside one that it read.
pub(super) fn on_list(
    (loaded, repo): (&Loaded, &Repo),
    store: &Results,
    changed: &[String],
    seen: &Seen,
) -> Vec<Found> {
    let list = store.compiled();
    let owners = OnceCell::new();
    let owned = |path: &&str| {
        let owners = owners.get_or_init(|| Owners::new(&loaded.project).ok());
        let own = path.strip_prefix(repo.prefix.as_str());
        own.is_some_and(|own| owners.as_ref().is_some_and(|owners| owners.owns(own)))
    };
    let types = |target: &str| {
        let target = loaded.config.model.targets.get(target);
        target.is_some_and(|target| target.rung == Rung::Typecheck)
    };
    let taken = |target: &str| {
        let mut near = types(target).then(|| list.beside(target, changed))?;
        near.find(|path| !owned(path))
    };
    let targets = list.iter().filter(|(target, _)| !seen.finds(target));
    let picked = targets.filter_map(|(target, _)| {
        let path = list.first(target, changed).or_else(|| taken(target))?;
        Some(Found {
            target: target.to_owned(),
            path: Some(path.to_owned()),
            by: Unseen::Compiled,
            kept_by: None,
        })
    });
    picked.collect()
}
