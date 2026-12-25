//! One block: commands that make files, and then end.

use crate::config::keys::recipe::{Language, Requested};
use crate::config::keys::words::expand;
use crate::select::Pattern;
use fastgate_diag::Location;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The name whose value is the checkout's full path. It never counts for a pass.
const PROJECT_WORD: &str = "project";

/// One block: commands that make files, and then end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Its commands in order, as written. [`Block::filled`] gives them their values.
    pub run: Vec<Vec<String>>,
    pub cleanup: Vec<Vec<String>>,
    /// The folder where its commands start, relative to the project. Empty is its main folder.
    pub root: String,
    pub reads: Vec<Pattern>,
    pub writes: Vec<Pattern>,
    pub packages: Vec<String>,
    pub language: Option<Language>,
    pub platform: Option<String>,
    /// The blocks it waits for.
    pub after: BTreeSet<String>,
    pub args: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub limit: Duration,
    pub request: BTreeMap<String, Requested>,
    pub wrap: Vec<String>,
    /// Whether an earlier good end can stand for a run.
    pub reuse: bool,
    pub sandbox: bool,
    pub source: Location,
}

/// The commands and variables of a block with their values in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filled {
    pub run: Vec<Vec<String>>,
    pub cleanup: Vec<Vec<String>>,
    pub env: BTreeMap<String, String>,
}

impl Block {
    /// Why no earlier good end can stand for a run of it, or `None` when one can.
    pub fn always(&self) -> Option<&'static str> {
        if !self.reuse {
            return Some("`reuse: false` says so");
        }
        if self.writes.is_empty() {
            return Some("it has no `writes`, so nobody can tell whether its files are there");
        }
        if !self.reads.is_empty() || !self.packages.is_empty() {
            return None;
        }
        match self.language {
            Some(language) if follows_scripts(language) => None,
            Some(language) if has_packages(language) => {
                Some("it names no `packages`, so its code is not known")
            }
            _ => Some("it has no `reads`, so nobody can tell whether its inputs changed"),
        }
    }

    /// Its commands and variables with each `{name}` in place. `given` holds the requested values.
    pub fn filled(
        &self,
        project: &str,
        given: &BTreeMap<String, String>,
    ) -> Result<Filled, String> {
        let base = |name: &str| match name {
            PROJECT_WORD => Some(project.to_owned()),
            _ => given.get(name).cloned(),
        };
        let unknown =
            |name: &str| format!("`{{{name}}}` has no value in `args`, `request` or `env`");
        let known = |name: &str| base(name).ok_or_else(|| unknown(name));
        let args = values(&self.args, known)?;
        let with_args = |name: &str| args.get(name).cloned().or_else(|| base(name));
        let mut env = values(&self.env, |name| {
            with_args(name).ok_or_else(|| unknown(name))
        })?;
        env.extend(given.clone());
        let all = |name: &str| {
            let value = with_args(name).or_else(|| env.get(name).cloned());
            value.ok_or_else(|| unknown(name))
        };
        let commands = |list: &[Vec<String>]| {
            let words = |words: &Vec<String>| words.iter().map(|word| expand(word, all)).collect();
            list.iter().map(words).collect::<Result<Vec<_>, _>>()
        };
        let wrapped = |list: &[Vec<String>]| {
            let prefix: Vec<String> = commands(std::slice::from_ref(&self.wrap))?.remove(0);
            let commands = commands(list)?.into_iter();
            Ok::<_, String>(
                commands
                    .map(|words| [prefix.clone(), words].concat())
                    .collect(),
            )
        };
        Ok(Filled {
            run: wrapped(&self.run)?,
            cleanup: commands(&self.cleanup)?,
            env,
        })
    }
}

fn values(
    list: &BTreeMap<String, String>,
    known: impl Fn(&str) -> Result<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let value = |(name, text): (&String, &String)| Ok((name.clone(), expand(text, &known)?));
    list.iter().map(value).collect()
}

/// Whether the code of a language is named by `packages`.
pub(super) fn has_packages(language: Language) -> bool {
    matches!(language, Language::Rust | Language::Go)
}

/// Whether fastgate follows the imports of a script that a command names.
pub fn follows_scripts(language: Language) -> bool {
    use Language::{JavaScript, Python, TypeScript};
    matches!(language, Python | TypeScript | JavaScript)
}
