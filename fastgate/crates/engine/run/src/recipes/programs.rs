//! The programs that a block's commands and their scripts start.

use super::Blocks;
use super::code::Code;
use crate::verdict_cache::{ask_managers, inner_tools};
use fastgate_cache::declared;
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long the questions of one block may take together.
const LIMIT: Duration = Duration::from_secs(10);

impl Blocks<'_> {
    /// The programs that the commands start, with what leads to each.
    pub(super) fn programs(
        &self,
        block: &Block,
        filled: &Filled,
    ) -> Result<BTreeSet<PathBuf>, String> {
        // What a block's tool starts itself, for the code of its language.
        let builders: &[&str] = match block.language.filter(|_| !block.packages.is_empty()) {
            Some(CodeLanguage::Rust) => &["cargo", "rustc"],
            Some(CodeLanguage::Go) => &["go"],
            _ => &[],
        };
        let builders = builders.iter().map(|name| (*name).to_owned());
        let mut names: BTreeSet<String> = builders.collect();
        let folder = self.root.join(&block.root);
        let search = declared::search(&pairs(&self.environment(filled)));
        for words in &filled.run {
            names.extend(words.first().cloned());
            // A shell text that hides which programs it starts still names its own shell.
            names.extend(inner_tools(&folder, &search, words).unwrap_or_default());
        }
        let mut paths = BTreeSet::new();
        self.chains(block, filled, &names, |chain| {
            paths.extend(chain?);
            Ok(())
        })?;
        Ok(paths)
    }

    /// The programs that its scripts call. A name that leads nowhere is a function of the script,
    /// or a program that the script can do without.
    pub(super) fn called(&self, block: &Block, filled: &Filled, code: &Code) -> BTreeSet<PathBuf> {
        let names = code.calls.iter().filter(|name| !name.contains(['/', '$']));
        let mut paths = BTreeSet::new();
        let found = self.chains(block, filled, &names.cloned().collect(), |chain| {
            paths.extend(chain.unwrap_or_default());
            Ok(())
        });
        found.map_or_else(|_| BTreeSet::new(), |()| paths)
    }

    /// Hands `take` each of `names` as the files that lead to its program, such as a version
    /// manager's stand-in and what it stands for.
    fn chains(
        &self,
        block: &Block,
        filled: &Filled,
        names: &BTreeSet<String>,
        mut take: impl FnMut(Result<Vec<PathBuf>, String>) -> Result<(), String>,
    ) -> Result<(), String> {
        let env = self.environment(filled);
        let folder = self.root.join(&block.root);
        let search = declared::search(&pairs(&env));
        let ask = ask_managers(&folder, &env);
        let until = Instant::now() + LIMIT;
        for name in names {
            let chain = declared::interpreter_chain(name, until, |name| {
                declared::program(&folder, &search, name, &ask)
            });
            let chain = chain.map(|chain| chain.into_iter().collect());
            take(chain.map_err(|why| format!("`{name}`: {}", why.0)))?;
        }
        Ok(())
    }
}

fn pairs(env: &BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
    let pairs = env.iter().map(|(name, value)| (name.into(), value.into()));
    pairs.collect()
}
