//! One block: commands that make files, and then end.

use crate::config::keys::recipe::{Language, Requested};
use crate::config::keys::words::expand;
use crate::select::Pattern;
use crate::select::chosen::taken;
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
    /// Whether its file has the line `reads`, also with an empty list. Then the project has said
    /// what its commands open beside the files that they name.
    pub has_reads: bool,
    pub writes: Vec<Pattern>,
    /// Name of a block-local variable that may hold a disposable directory.
    pub ram_folder: Option<String>,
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
    /// Whether nobody can tell which files it makes, because it names none in `writes`.
    pub fn makes_unknown(&self) -> bool {
        taken(&self.writes).next().is_none()
    }

    /// Why no earlier good end can stand for a run of it, or `None` when one can.
    pub fn always(&self) -> Option<&'static str> {
        if !self.reuse {
            return Some("`reuse: false` says so");
        }
        if self.makes_unknown() {
            return Some("it has no `writes`, so nobody can tell whether its files are there");
        }
        self.reads_unknown()
    }

    /// Why nobody can tell all the files that it depends on, or `None`.
    pub fn reads_unknown(&self) -> Option<&'static str> {
        if !self.packages.is_empty() {
            return None;
        }
        match self.language {
            // Its data can stand in `reads`, but nobody would notice that its code does not.
            Some(language) if has_packages(language) => {
                Some("it names no `packages`, so its code is not known")
            }
            _ if self.has_reads => None,
            Some(language) if follows_scripts(language) => None,
            _ => Some("it has no `reads`, so nobody can tell whether its inputs changed"),
        }
    }

    /// What can select it by a file's name alone: its `reads`, the scripts that its commands name,
    /// and the code of its language, wider than what it uses.
    pub fn selectors(&self) -> Vec<Pattern> {
        super::made::of(self)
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
            let with = |words: Vec<String>| [prefix.clone(), words].concat();
            Ok::<_, String>(commands(list)?.into_iter().map(with).collect())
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
