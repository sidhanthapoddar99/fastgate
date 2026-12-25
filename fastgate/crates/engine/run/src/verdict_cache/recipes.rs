//! What a target's key holds of the recipes that it names: the content of the files that each block
//! made, and never the run that made them. A block that must run first leaves no key, because
//! nobody knows yet what it will make.

use super::Run;
use super::around::Beside;
use crate::recipes::{Blocks, Files, Moment};
use fastgate_cache::Unkeyable;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::chosen::taken;
use std::collections::BTreeMap;

/// The files of each block at the last look, or why the block must run first.
pub(super) type Contents = BTreeMap<String, Result<Files, String>>;

/// The blocks of the project, and what the last look saw of them.
#[derive(Default)]
pub(super) struct Batch<'a> {
    pub(super) blocks: Option<Blocks<'a>>,
    pub(super) contents: Contents,
    /// What the last look found.
    moment: Moment,
}

impl<'a> Batch<'a> {
    pub(super) fn new(blocks: Option<Blocks<'a>>) -> Self {
        Self {
            blocks,
            ..Self::default()
        }
    }
}

impl Run<'_> {
    /// Looks at the files of every block that one of `targets` names. A file can move between two
    /// looks, so each look asks for every file again.
    pub(super) fn observe_recipes<'t>(&mut self, targets: impl Iterator<Item = &'t str>) {
        let batch = &mut self.recipes;
        let Some(blocks) = &batch.blocks else {
            return;
        };
        batch.moment = std::mem::take(&mut batch.moment).later();
        let recipes = &self.loaded.config.recipes;
        let named = targets.flat_map(|target| recipes.of(target));
        batch.contents.extend(blocks.files(named, &batch.moment));
    }
}

/// Adds what the blocks of `target` made to its key. Its files count by that alone.
pub(super) fn append(
    target: &str,
    (loaded, contents): (&Loaded, &Contents),
    facts: &mut Vec<(String, String)>,
    beside: &mut Beside,
) -> Result<(), Unkeyable> {
    let recipes = &loaded.config.recipes;
    let mut behind = recipes.needed([target]).into_iter();
    if let Some(name) = behind.find(|name| recipes.blocks[*name].makes_unknown()) {
        let why = format!("the recipe `{name}` has no `writes`, so nobody can tell what it made");
        return Err(Unkeyable::new(why));
    }
    let own = loaded.compiled.model().targets.get(target);
    let reads = own.map_or(&[][..], |target| &target.reads);
    for name in recipes.of(target) {
        let files = match contents.get(name) {
            Some(files) => files.as_ref().map_err(Clone::clone),
            None => Err(format!("the recipe `{name}` could not be looked at")),
        };
        let files = files.map_err(Unkeyable::new)?;
        facts.push((format!("recipe {name}"), files.content(reads)));
        beside
            .made
            .extend(taken(&recipes.blocks[name].writes).cloned());
    }
    Ok(())
}
