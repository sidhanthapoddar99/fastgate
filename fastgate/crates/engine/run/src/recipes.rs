//! The blocks of the recipes: whether what a block made still stands, and its commands when not.
//!
//! A block is kept when everything that it depends on is as it was at its last good end, and the
//! files that it makes are there with the content that it left. What depends on its files holds
//! their content and never the run, so a block that made the same again leaves everything behind it
//! as it was.

mod awaited;
mod code;
mod counted;
mod environment;
mod evidence;
mod failed;
mod files;
pub mod folder;
mod looked;
mod make;
mod moment;
mod programs;
mod record;
mod run;
#[cfg(all(test, unix))]
mod tests;

use crate::language::Languages;
use crate::verdict_cache::Look;
pub use awaited::awaited;
pub use failed::Blocked;
use fastgate_cache::ordinary::{Records, Results};
use fastgate_store::{CaseKeys, Home, ProjectId};
use fastgate_workspace::config::{Block, Config, Loaded};
pub use make::{Making, Share, Tells, Told, ready};
pub use moment::Moment;
pub(crate) use record::{Files, MadeDiff};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

/// The blocks of one checkout, and what their records say.
pub struct Blocks<'a> {
    root: &'a Path,
    config: &'a Config,
    languages: &'a Languages<'a>,
    store: Records,
    loaded: &'a Loaded,
    keys: CaseKeys,
    /// The grant that this process works under. A block that it made or found kept is settled for
    /// everything else under the same grant, such as the other rungs of a gate.
    grant: Option<String>,
}

impl<'a> Blocks<'a> {
    /// `None` when nothing can be written down here. Then no block is ever kept.
    pub fn open(
        loaded: &'a Loaded,
        (home, project): (&Home, &ProjectId),
        languages: &'a Languages<'a>,
    ) -> Option<Self> {
        let store = Results::open_verdict(home, project).ok()?;
        Self::over(loaded, (&store, home), languages)
    }

    /// The blocks with their records in `store`. `None` for a project without a block, too.
    pub(crate) fn over(
        loaded: &'a Loaded,
        (store, home): (&Results, &Home),
        languages: &'a Languages<'a>,
    ) -> Option<Self> {
        let some = !loaded.config.recipes.blocks.is_empty();
        some.then(|| {
            Some(Self {
                root: &loaded.root,
                config: &loaded.config,
                languages,
                store: store.records(&loaded.root),
                loaded,
                keys: home.existing_case_keys().ok()??,
                grant: languages.grant.clone(),
            })
        })?
    }

    fn block(&self, name: &str) -> &'a Block {
        &self.config.recipes.blocks[name]
    }

    /// Those of the blocks behind `targets` that must run first, each with the reason. A `fresh`
    /// run makes each of them once more.
    pub fn due<'t>(
        &self,
        targets: impl IntoIterator<Item = &'t str>,
        (fresh, moment): (bool, &Moment),
    ) -> BTreeMap<String, String> {
        let names = self.config.recipes.needed(targets);
        self.first(&names, (fresh, moment))
    }

    /// Those of `names` that must run first, each with the reason. `names` holds what each of them
    /// waits for too.
    fn first(
        &self,
        names: &BTreeSet<&str>,
        (fresh, moment): (bool, &Moment),
    ) -> BTreeMap<String, String> {
        let mut due: BTreeMap<String, String> = BTreeMap::new();
        for name in self.config.recipes.in_order(names) {
            let mut after = self.block(name).after.iter();
            let why = match after.find(|name| due.contains_key(*name)) {
                Some(first) => Some(format!("`{first}`, which it waits for, runs first")),
                None => self.why_due(name, (fresh, moment)),
            };
            due.extend(why.map(|why| (name.to_owned(), why)));
        }
        due
    }

    /// Why the block must run now, or `None` when what it made still stands. What it waits for is
    /// settled.
    fn why_due(&self, name: &str, (fresh, moment): (bool, &Moment)) -> Option<String> {
        if self.is_kept(name, (fresh, moment)) {
            return None;
        }
        let record = self.record(name, moment);
        let good = record.as_deref().filter(|record| record.failed.is_none());
        let Some(record) = good else {
            return Some("it has no good end in this checkout yet".into());
        };
        if fresh {
            return Some("this run reuses nothing".into());
        }
        if let Some(why) = self.block(name).always() {
            return Some(why.to_owned());
        }
        if record.key.is_none() {
            let written = || "a file that it depends on was written while it last ran".into();
            return Some(record.unknown.clone().unwrap_or_else(written));
        }
        let made = match self.made(name, moment) {
            Ok(made) if made.each == record.made.each => made,
            Ok(_) => return Some("a file that it made is gone or was changed".into()),
            Err(why) => return Some(why),
        };
        match self.evidence(name, Some(record), moment) {
            Ok(evidence) if Some(&evidence.key) == record.key.as_ref() => {
                self.settle(name, &evidence, made, (record, moment));
                None
            }
            Ok(evidence) => Some(evidence.moved(record)),
            Err(why) => Some(why),
        }
    }

    /// The files that each of the blocks `names` made, for the key of what reads them. A block that
    /// must run first has none, and neither has one that waits for such a block.
    pub(crate) fn files<'t>(
        &self,
        names: impl IntoIterator<Item = &'t str>,
        moment: &Moment,
    ) -> BTreeMap<String, Result<Files, String>> {
        let names: BTreeSet<&str> = names.into_iter().collect();
        let behind = self.config.recipes.closure(names.iter().copied());
        let due = self.first(&behind, (false, moment));
        let files = |name: &str| match due.get(name) {
            Some(why) => Err(format!("the recipe `{name}` runs first: {why}")),
            None => self.made(name, moment),
        };
        names
            .into_iter()
            .map(|name| (name.to_owned(), files(name)))
            .collect()
    }

    /// The names of the files that the blocks behind `target` made, of each that made all of its own.
    pub fn made_for(&self, target: &str, moment: &Moment) -> BTreeSet<String> {
        let needed = self.config.recipes.needed([target]).into_iter();
        let written = needed.filter_map(|name| self.written(name, moment).ok());
        written
            .flat_map(|names| names.iter().cloned().collect::<Vec<_>>())
            .collect()
    }

    /// Each block that must run again because of one of `changed`, paths from the project's main
    /// folder, or because of a file that it made or that Git ignores. `untracked` are the paths in
    /// `changed` that Git does not track.
    pub fn moved(
        &self,
        (changed, untracked): (&[String], &BTreeSet<String>),
        look: Option<&Arc<Look>>,
    ) -> BTreeMap<String, String> {
        let moment = Moment::at(look);
        let names = self.config.recipes.blocks.keys();
        let moved = |name: &String| {
            let why = self.moved_by(name, (changed, untracked), &moment)?;
            Some((name.clone(), why))
        };
        names.filter_map(moved).collect()
    }
}
