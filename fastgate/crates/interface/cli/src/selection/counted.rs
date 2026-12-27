//! The checks whose keys count a changed file outside their own paths: one that a recipe uses, a
//! script that a command leads to, a setting of a test tool, or a module that ty can find. The code
//! that makes the keys says which files these are.

use super::inputs::{Inputs, Wide, add as select};
use fastgate_run::recipes::Blocks;
use fastgate_run::verdict_cache as keys;
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Changes;
use fastgate_workspace::select::chosen::Chosen;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// `tracked` are the names that Git tracks, when somebody asked for them already.
pub(super) fn add(
    loaded: &Loaded,
    repo: &Repo,
    (changes, tracked): (&Changes, Option<&[String]>),
    inputs: &mut Inputs,
    mut due: Option<&mut Inputs>,
) -> Option<Wide> {
    let blocks = &loaded.config.recipes;
    let changed = super::unseen::from_top(repo, changes);
    searching(loaded, changes, inputs);
    if changed.is_empty() && blocks.blocks.is_empty() {
        return None;
    }
    let look = (!changed.is_empty()).then(|| look(loaded, repo, changes, tracked));
    let look = look.flatten().map(Arc::new);
    let commands = look.as_ref().map(|look| {
        let changed = changes.paths.iter().map(|path| loaded.root.join(path));
        keys::moved(loaded, look, &changed.collect::<Vec<_>>())
    });
    let commands = commands.unwrap_or_default();
    let settings = look.as_ref().map(|look| {
        crate::languages::known(|languages| {
            keys::moved_settings(languages, (loaded, &repo.prefix, look), &changed)
        })
    });
    let settings = settings.unwrap_or_default();
    let mut wide = None;
    let recipes = moved(loaded, repo, look.as_ref(), changes);
    for name in loaded.config.runs.keys().chain(loaded.config.checks.keys()) {
        for part in loaded.config.execution_names(name) {
            if let Some(path) = commands.get(part) {
                let own = path.strip_prefix(&loaded.root).unwrap_or(path);
                select(inputs, name, own);
            }
            if let Some(path) = settings.get(part) {
                let own = Path::new(path).strip_prefix(&repo.prefix);
                select(inputs, name, own.unwrap_or(&repo.top.join(path)));
            }
        }
        for block in blocks.needed(loaded.config.execution_names(name)) {
            if let Some(why) = recipes.get(block) {
                select(due.as_deref_mut().unwrap_or(inputs), name, Path::new(why));
                if wide.is_none() && due.is_some() {
                    wide = Wide::recipe(loaded, changes, name, block, why);
                }
            }
        }
    }
    wide
}

/// The first changed Python file, for each type check that says which folders it searches and not
/// which files it read there, such as that of ty. Its pass answers where the file was no input.
pub(super) fn searching(loaded: &Loaded, changes: &Changes, inputs: &mut Inputs) {
    let is_python = |path: &&String| path.ends_with(".py") || path.ends_with(".pyi");
    let Some(path) = changes.paths.iter().find(is_python) else {
        return;
    };
    for (name, check) in &loaded.config.checks {
        if check.unit.tool == Tool::Ty {
            select(inputs, name, Path::new(path));
        }
    }
}

/// A look at the checkout that asks Git nothing where the names are known. Only Git can list what
/// lies above the project's main folder, or in a submodule.
fn look(
    loaded: &Loaded,
    repo: &Repo,
    changes: &Changes,
    tracked: Option<&[String]>,
) -> Option<keys::Look> {
    let whole = |names: &&[String]| {
        repo.prefix.is_empty() && !names.iter().any(|name| name == ".gitmodules")
    };
    match tracked.filter(whole) {
        Some(names) => {
            let names = names.iter().chain(&changes.untracked).cloned();
            Some(keys::Look::of_names(loaded, names.collect()))
        }
        None => keys::look(loaded).ok(),
    }
}

/// Each recipe that must run again because of one of `changes`, with the path. Before fastgate has
/// a home here, the names in the config say which files count.
fn moved(
    loaded: &Loaded,
    repo: &Repo,
    look: Option<&Arc<keys::Look>>,
    changes: &Changes,
) -> BTreeMap<String, String> {
    let blocks = &loaded.config.recipes.blocks;
    if blocks.is_empty() {
        return BTreeMap::new();
    }
    let kept = crate::runview::kept_home(loaded, Some(repo));
    let known = kept.and_then(|(home, project)| {
        crate::languages::of_project((loaded, &home, &project), None, |languages| {
            let blocks = Blocks::open(loaded, (&home, &project), languages)?;
            Some(blocks.moved((&changes.paths, &changes.untracked), look))
        })
    });
    known.unwrap_or_else(|| {
        let moved = blocks.iter().filter_map(|(name, block)| {
            let named = Chosen::new(&block.selectors(), "a recipe's inputs", &mut Vec::new())?;
            let made = Chosen::new(&block.writes, "a recipe's outputs", &mut Vec::new());
            let path = changes
                .paths
                .iter()
                .find(|path| named.holds(path) || made.as_ref().is_some_and(|w| w.holds(path)))?;
            Some((name.clone(), path.clone()))
        });
        moved.collect()
    })
}
