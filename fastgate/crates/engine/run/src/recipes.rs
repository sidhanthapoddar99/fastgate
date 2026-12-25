//! The blocks of the recipes: whether what a block made still stands, and its commands when not.
//!
//! A block is kept when everything that it depends on is as it was at its last good end, and the
//! files that it makes are there with the content that it left. What depends on its files holds
//! their content and never the run, so a block that made the same again leaves everything behind it
//! as it was.

mod code;
mod counted;
mod environment;
mod evidence;
mod files;
mod make;
mod programs;
mod record;
mod run;
#[cfg(all(test, unix))]
mod tests;

use crate::language::Languages;
use crate::verdict_cache::Look;
pub(crate) use code::Moment;
use fastgate_cache::ordinary::{Records, Results};
use fastgate_store::{CaseKeys, Home, ProjectId};
use fastgate_workspace::config::{Block, Config, Loaded};
pub use make::{Blocked, Making, Tells};
pub(crate) use record::Files;
use record::Record;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The blocks of one checkout, and what their records say.
pub struct Blocks<'a> {
    root: &'a Path,
    config: &'a Config,
    languages: &'a Languages<'a>,
    store: Records,
    /// Holds what earlier looks at the checkout read of its files.
    index: PathBuf,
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
                index: store.folder().to_owned(),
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
        fresh: bool,
    ) -> BTreeMap<String, String> {
        let names = self.config.recipes.needed(targets);
        self.first(&names, (fresh, &Moment::default()))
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
                None => self.why_due(name, self.record(name).as_ref(), (fresh, moment)),
            };
            due.extend(why.map(|why| (name.to_owned(), why)));
        }
        due
    }

    /// Why the block must run now, or `None` when what it made still stands. What it waits for is
    /// settled.
    fn why_due(
        &self,
        name: &str,
        record: Option<&Record>,
        (fresh, moment): (bool, &Moment),
    ) -> Option<String> {
        let Some(record) = record.filter(|record| record.failed.is_none()) else {
            return Some("it has no good end in this checkout yet".into());
        };
        if self.settled(record) {
            return None;
        }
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
        match self.made(name, Some(record)) {
            Ok(made) if made.each == record.made.each => {}
            Ok(_) => return Some("a file that it made is gone or was changed".into()),
            Err(why) => return Some(why),
        }
        match self.evidence(name, Some(record), moment) {
            Ok(evidence) if Some(&evidence.key) == record.key.as_ref() => {
                self.settle(name, record, evidence);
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
        names: impl IntoIterator<Item = &'t String>,
    ) -> BTreeMap<String, Result<Files, String>> {
        let names: BTreeSet<&str> = names.into_iter().map(String::as_str).collect();
        let behind = self.config.recipes.closure(names.iter().copied());
        let due = self.first(&behind, (false, &Moment::default()));
        let files = |name: &str| match due.get(name) {
            Some(why) => Err(format!("the recipe `{name}` runs first: {why}")),
            None => self.made(name, self.record(name).as_ref()),
        };
        names
            .into_iter()
            .map(|name| (name.to_owned(), files(name)))
            .collect()
    }

    /// The files that the blocks behind `target` made, of each that stands.
    pub fn made_for(&self, target: &str) -> BTreeSet<String> {
        let needed = self.config.recipes.needed([target]).into_iter();
        let made = needed.filter_map(|name| self.made(name, self.record(name).as_ref()).ok());
        made.flat_map(|files| files.each.into_keys()).collect()
    }

    /// Each block that must run again because of one of `changed`, paths from the project's main
    /// folder, or of a file that Git ignores, with that path.
    pub fn moved(&self, changed: &[String], look: Option<&Arc<Look>>) -> BTreeMap<String, String> {
        let moment = Moment::at(look);
        let names = self.config.recipes.blocks.keys();
        let moved = |name: &String| Some((name.clone(), self.moved_by(name, changed, &moment)?));
        names.filter_map(moved).collect()
    }
}
