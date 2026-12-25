//! The checks whose keys count a changed file outside their own paths: one that a recipe uses, or a
//! script that a command leads to. The code that makes the keys says which files these are.

use super::inputs::{Inputs, add as select};
use fastgate_cache::files::Files;
use fastgate_run::recipes::Blocks;
use fastgate_run::verdict_cache as keys;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Changes;
use fastgate_workspace::select::chosen::Chosen;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub(super) fn add(loaded: &Loaded, repo: &Repo, changes: &Changes, inputs: &mut Inputs) {
    let blocks = &loaded.config.recipes;
    if changes.paths.is_empty() && blocks.blocks.is_empty() {
        return;
    }
    let kept = crate::runview::kept_home(loaded, Some(repo));
    let files = keys::look(loaded).ok().map(Arc::new);
    let commands = files.as_ref().map(|files| {
        let changed = changes.paths.iter().map(|path| loaded.root.join(path));
        keys::moved(loaded, files, &changed.collect::<Vec<_>>())
    });
    let commands = commands.unwrap_or_default();
    let look = kept.zip(files);
    let recipes = moved(loaded, look.as_ref(), &changes.paths);
    for name in loaded.config.runs.keys().chain(loaded.config.checks.keys()) {
        for part in loaded.config.execution_names(name) {
            if let Some(path) = commands.get(part) {
                let own = path.strip_prefix(&loaded.root).unwrap_or(path);
                select(inputs, name, own);
            }
        }
        for block in blocks.needed(loaded.config.execution_names(name)) {
            if let Some(why) = recipes.get(block) {
                select(inputs, name, Path::new(why));
            }
        }
    }
}

/// Each recipe that must run again for `changed`, with the path or another reason. Before fastgate
/// has a home here, the names in the config say which files count.
fn moved(
    loaded: &Loaded,
    look: Option<&((Home, ProjectId), Arc<Files>)>,
    changed: &[String],
) -> BTreeMap<String, String> {
    let blocks = &loaded.config.recipes.blocks;
    if blocks.is_empty() {
        return BTreeMap::new();
    }
    let known = look.and_then(|((home, project), files)| {
        crate::languages::of_project((loaded, home, project), None, |languages| {
            let blocks = Blocks::open(loaded, (home, project), languages)?;
            Some(blocks.moved(changed, files))
        })
    });
    known.unwrap_or_else(|| {
        let moved = blocks.iter().filter_map(|(name, block)| {
            let named = Chosen::new(&block.selectors(), "a recipe's inputs", &mut Vec::new())?;
            let path = changed.iter().find(|path| named.holds(path))?;
            Some((name.clone(), path.clone()))
        });
        moved.collect()
    })
}
