//! What a target's key holds of the recipes that it names: the content of the files that each block
//! made, and never the run that made them. A block that must run first leaves no key, because
//! nobody knows yet what it will make.

use super::Run;
use super::around::Beside;
use crate::recipes::{Blocks, Files, Moment};
use fastgate_base::path::slashes;
use fastgate_cache::Unkeyable;
use fastgate_cache::ordinary::facts;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::taken;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The files of each block at the last look, or why the block must run first.
pub(super) type Contents = BTreeMap<String, Result<Files, String>>;

/// The blocks of the project, and what the last look saw of them.
#[derive(Default)]
pub(super) struct Batch<'a> {
    pub(super) blocks: Option<Blocks<'a>>,
    pub(super) contents: Contents,
    /// What the last look found.
    pub(super) moment: Moment,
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
    /// A source edit may reach just one package, but the files its recipe made
    /// can reach every package. Decide after the recipe, before asking the graph.
    pub(super) fn check_recipe_scope(
        &mut self,
        target: &str,
        keys: &mut super::narrowed::Keys,
    ) -> Option<super::boundary::Recorded> {
        let mut learned = super::boundary::Recorded::default();
        if self.scoped.contains_key(target) && self.loaded.config.has_prerequisites(target) {
            if !self.audit {
                learned.record = self.store.counted(&self.loaded.root, target);
            }
            let known = learned.record.as_ref();
            if !known.is_some_and(|record| record.same_recipes(&keys.failed)) {
                self.scoped.to_mut().remove(target);
                keys.own = keys.whole.take()?;
            }
        }
        Some(learned)
    }

    /// Without a completed lookup there is no proof of what the recipe made.
    pub(crate) fn recipe_scope(&self, target: &str) -> bool {
        self.scoped.contains_key(target)
            && self.pending.get(target).is_some_and(|pending| {
                pending.later.is_none() || pending.before.facts() == pending.start().facts()
            })
    }

    /// Looks at the files of every block that one of `targets` names. A file can move between two
    /// looks, so each look asks for every file again.
    pub(super) fn observe_recipes<'t>(&mut self, targets: impl Iterator<Item = &'t str>) {
        let batch = &mut self.recipes;
        let Some(blocks) = &batch.blocks else {
            return;
        };
        batch.moment = std::mem::take(&mut batch.moment).later();
        let recipes = &self.loaded.config.recipes;
        let seen = blocks.files(recipes.needed(targets), &batch.moment);
        batch.contents.extend(seen);
    }

    /// How many of the `learned` files, paths from `top`, nobody named, and the first of them. The
    /// `writes` of a recipe name a file already.
    pub(super) fn unnamed(
        &self,
        target: &str,
        (top, learned): (&Path, &[PathBuf]),
    ) -> (usize, Option<PathBuf>) {
        let made = self.loaded.config.recipes.made(target);
        let named = |path: &Path| self.own(path).is_some_and(|own| made.holds(&own));
        let mut unnamed = learned.iter().filter(|path| !named(&top.join(path)));
        (unnamed.clone().count(), unnamed.next().cloned())
    }

    /// The first of the `learned` files, paths from `top`, that a recipe makes for which `target` does
    /// not wait, and the recipe.
    pub(super) fn forgets(
        &self,
        target: &str,
        (top, learned): (&Path, &[PathBuf]),
    ) -> Option<(PathBuf, String)> {
        let others = self.loaded.config.recipes.made_by_others(target);
        learned.iter().find_map(|path| {
            let recipe = others.maker(&self.own(&top.join(path))?)?;
            Some((path.clone(), recipe.to_owned()))
        })
    }

    /// Whether the key of `target` counts the file at an absolute path by a recipe.
    pub(super) fn counts_made(&self, target: &str) -> impl Fn(&Path) -> bool {
        let contents = &self.recipes.contents;
        let blocks = counting(target, self.loaded, contents).into_iter();
        let files = blocks.filter_map(|name| contents.get(name)?.as_ref().ok());
        let reads = reads(self.loaded, target);
        let counted = files.flat_map(|files| files.counted(reads));
        let counted: BTreeSet<&String> = counted.map(|(path, _)| path).collect();
        move |path| self.own(path).is_some_and(|own| counted.contains(&own))
    }

    /// The path from the project's main folder.
    pub(super) fn own(&self, path: &Path) -> Option<String> {
        slashes(path.strip_prefix(&self.loaded.root).ok()?)
    }
}

/// The blocks whose files count for `target`: those that it names, and those that they wait for,
/// because the target can open these files too. When its `reads` name a part of what was made, a
/// block that only another one waits for counts no more than its own files among them.
fn counting<'l>(target: &str, loaded: &'l Loaded, contents: &Contents) -> Vec<&'l str> {
    let recipes = &loaded.config.recipes;
    let reads = reads(loaded, target);
    let files = |name: &str| contents.get(name)?.as_ref().ok();
    let named = |name: &str| files(name).is_some_and(|files| files.named(reads));
    let mut behind: Vec<&str> = recipes.needed([target]).into_iter().collect();
    if behind.iter().any(|name| named(name)) {
        let own = recipes.of(target);
        behind.retain(|name| named(name) || own.iter().any(|own| own == name));
    }
    behind
}

/// Adds what the blocks behind `target` made to its key. Its files count by that alone.
pub(super) fn append(
    target: &str,
    (loaded, contents): (&Loaded, &Contents),
    facts: &mut Vec<(String, String)>,
    beside: &mut Beside,
) -> Result<(), Unkeyable> {
    let recipes = &loaded.config.recipes;
    let behind = recipes.needed([target]);
    if let Some(name) = behind
        .iter()
        .find(|name| recipes.blocks[**name].makes_unknown())
    {
        let why = format!("the recipe `{name}` has no `writes`, so nobody can tell what it made");
        return Err(Unkeyable::new(why));
    }
    let reads = reads(loaded, target);
    for name in counting(target, loaded, contents) {
        let files = match contents.get(name) {
            Some(files) => files.as_ref().map_err(Clone::clone),
            None => Err(format!("the recipe `{name}` could not be looked at")),
        };
        let files = files.map_err(Unkeyable::new)?;
        facts.push((facts::recipe(name), files.content(reads)));
        beside
            .made
            .extend(taken(&recipes.blocks[name].writes).cloned());
    }
    Ok(())
}

/// The files that `target` itself reads.
pub(super) fn target_reads<'l>(loaded: &'l Loaded, target: &str) -> &'l [Pattern] {
    reads(loaded, target)
}

/// The files that `target` itself reads.
fn reads<'l>(loaded: &'l Loaded, target: &str) -> &'l [Pattern] {
    let own = loaded.compiled.model().targets.get(target);
    own.map_or(&[], |target| &target.reads)
}
