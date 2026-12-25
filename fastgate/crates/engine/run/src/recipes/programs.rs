//! The programs that a block's commands and their scripts start.

use super::Blocks;
use super::moment::Moment;
use crate::verdict_cache::inner_tools;
use fastgate_cache::declared;
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the questions of one block may take together.
const LIMIT: Duration = Duration::from_secs(10);

impl Blocks<'_> {
    /// The programs that the commands start, with what leads to each.
    pub(super) fn programs(
        &self,
        (block, filled): (&Block, &Filled),
        moment: &Moment,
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
        let chains = self.chains((block, filled), &names, moment);
        let chains = chains.into_iter().collect::<Result<Vec<_>, _>>()?;
        Ok(chains.into_iter().flatten().collect())
    }

    /// The programs that its scripts call. A name that leads nowhere is a function of the script,
    /// or a program that the script can do without.
    pub(super) fn called(
        &self,
        block: (&Block, &Filled),
        calls: &BTreeSet<String>,
        moment: &Moment,
    ) -> BTreeSet<PathBuf> {
        let names = calls.iter().filter(|name| !name.contains(['/', '$']));
        let chains = self.chains(block, &names.cloned().collect(), moment);
        chains.into_iter().flatten().flatten().collect()
    }

    /// Each of `names` as the files that lead to its program, such as a version manager's stand-in
    /// and what it stands for.
    fn chains(
        &self,
        (block, filled): (&Block, &Filled),
        names: &BTreeSet<String>,
        moment: &Moment,
    ) -> Vec<Result<Vec<PathBuf>, String>> {
        let env = self.environment(filled);
        let folder = self.root.join(&block.root);
        let search = declared::search(&pairs(&env));
        let managers = moment.managers();
        let ask = |manager: &Path, name: &str| managers.choice((manager, name), &folder, &env);
        let until = Instant::now() + LIMIT;
        let chain = |name: &String| {
            let chain = declared::interpreter_chain(name, until, |name| {
                declared::program(&folder, &search, name, &ask)
            });
            let chain = chain.map(|chain| chain.into_iter().collect());
            chain.map_err(|why| format!("`{name}`: {}", why.0))
        };
        names.iter().map(chain).collect()
    }
}

fn pairs(env: &BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
    let pairs = env.iter().map(|(name, value)| (name.into(), value.into()));
    pairs.collect()
}
