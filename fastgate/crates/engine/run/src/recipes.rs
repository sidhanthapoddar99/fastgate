//! The blocks of the recipes: whether what a block made still stands, and its commands when not.
//!
//! A block is kept when everything that it depends on is as it was at its last good end, and the
//! files that it makes are there with the content that it left. What depends on its files holds
//! their content and never the run, so a block that made the same again leaves everything behind it
//! as it was.

mod evidence;
mod files;
mod make;
mod record;
mod request;
mod run;
#[cfg(all(test, unix))]
mod tests;

use crate::language::Languages;
use fastgate_cache::ordinary::Results;
use fastgate_store::{CaseKeys, Home, ProjectId};
use fastgate_workspace::config::{Block, Config, Loaded};
pub use make::{Blocked, Making, Tells};
use record::Record;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The blocks of one checkout, and what their records say.
pub struct Blocks<'a> {
    root: &'a Path,
    config: &'a Config,
    languages: &'a Languages<'a>,
    store: Results,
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
        grant: Option<String>,
    ) -> Option<Self> {
        Some(Self {
            root: &loaded.root,
            config: &loaded.config,
            languages,
            store: Results::open_verdict(home, project).ok()?,
            keys: home.case_keys().ok()?,
            grant,
        })
    }

    fn block(&self, name: &str) -> &'a Block {
        &self.config.recipes.blocks[name]
    }

    /// Those of the blocks behind `targets` that must run first, each with the reason.
    pub fn due<'t>(&self, targets: impl IntoIterator<Item = &'t str>) -> BTreeMap<String, String> {
        let recipes = &self.config.recipes;
        let mut names = BTreeSet::new();
        for target in targets {
            names.extend(recipes.needed([target]).into_iter().map(str::to_owned));
        }
        let names = recipes.closure(names.iter().map(String::as_str));
        let mut due: BTreeMap<String, String> = BTreeMap::new();
        for name in recipes.in_order(&names) {
            let mut after = self.block(name).after.iter();
            let why = match after.find(|name| due.contains_key(*name)) {
                Some(first) => Some(format!("`{first}`, which it waits for, runs first")),
                None => self.why_due(name, self.record(name).as_ref()),
            };
            due.extend(why.map(|why| (name.to_owned(), why)));
        }
        due
    }

    /// Why the block must run now, or `None` when what it made still stands. What it waits for is
    /// settled.
    fn why_due(&self, name: &str, record: Option<&Record>) -> Option<String> {
        let Some(record) = record.filter(|record| record.failed.is_none()) else {
            return Some("it has no good end in this checkout yet".into());
        };
        if self.settled(record) {
            return None;
        }
        if let Some(why) = self.block(name).always() {
            return Some(why.to_owned());
        }
        match self.made(name, Some(record)) {
            Ok(made) if made.content == record.made.content => {}
            Ok(_) => return Some("a file that it made is gone or was changed".into()),
            Err(why) => return Some(why),
        }
        match self.evidence(name, Some(record)) {
            Ok(evidence) if Some(&evidence.key) == record.key.as_ref() => {
                self.settle(name, record, evidence);
                None
            }
            Ok(evidence) => Some(evidence.moved(record)),
            Err(why) => Some(why),
        }
    }

    /// The content of the files that the block made, for the key of what reads them.
    pub fn content(&self, name: &str) -> Result<String, String> {
        let record = self.record(name);
        let why = self.why_due(name, record.as_ref());
        if let Some(why) = why {
            return Err(format!("the recipe `{name}` runs first: {why}"));
        }
        Ok(self.made(name, record.as_ref())?.content)
    }
}
