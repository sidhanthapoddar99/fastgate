//! The options a `FASTGATE_*` environment variable or a command-line flag can set, and the trees
//! those layers become. Only the keys listed here are read from either.

use crate::config::load::migrate::numbers;
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use fastgate_base::env;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;

/// One option settable from outside the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionDef {
    /// The dotted config key.
    pub key: &'static str,
    /// The environment variable that sets it.
    pub env: &'static str,
    /// The long flag that sets it, with its dashes.
    pub flag: &'static str,
    /// The names that both had before, which go on working.
    pub old_env: Option<&'static str>,
    pub old_flag: Option<&'static str>,
}

/// The machine settings directory, resolved before the machine file is read.
pub const CONFIG_DIR: OptionDef = OptionDef {
    key: "config-dir",
    env: env::CONFIG_DIR_ENV,
    flag: "--config-dir",
    old_env: None,
    old_flag: None,
};

/// The key of [`OPTIONS`] that only a config in the old form has.
pub(in crate::config) const TIER: &str = "general.tier";
const CASE_LIMIT: &str = "checks.case-limit";
const LIMIT: &str = "checks.limit";

pub const OPTIONS: &[OptionDef] = &[
    OptionDef {
        key: CASE_LIMIT,
        env: env::CASE_LIMIT_ENV,
        flag: "--case-limit",
        old_env: Some(env::BUDGET_ENV),
        old_flag: Some("--budget"),
    },
    OptionDef {
        key: LIMIT,
        env: env::LIMIT_ENV,
        flag: "--limit",
        old_env: Some(env::TIMEOUT_ENV),
        old_flag: Some("--timeout"),
    },
    OptionDef {
        key: TIER,
        env: env::TIER_ENV,
        flag: "--tier",
        old_env: None,
        old_flag: None,
    },
    CONFIG_DIR,
];

impl OptionDef {
    /// Its variable names, the older one first, so the newer one wins.
    pub fn vars(&self) -> impl Iterator<Item = &'static str> {
        self.old_env.into_iter().chain([self.env])
    }

    /// The key in a config of the old form. It has no wide limit of a whole check.
    fn old_key(&self) -> Option<&'static str> {
        match self.key {
            CASE_LIMIT => Some("test.budget"),
            LIMIT => None,
            key => Some(key),
        }
    }
}

/// Which words the files of the project have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::config) enum Words {
    Old,
    New,
}

impl Words {
    fn key(self, option: &OptionDef) -> Option<&'static str> {
        match self {
            Self::Old => option.old_key(),
            Self::New => Some(option.key),
        }
    }
}

/// The option with this dotted key (accepting legacy aliases during the transition).
pub fn option(key: &str) -> Option<&'static OptionDef> {
    let canonical = crate::config::load::migrate::canonical_key(key);
    let lookup = canonical.as_deref().unwrap_or(key);
    let named = |option: &&OptionDef| option.key == lookup || option.old_key() == Some(lookup);
    OPTIONS.iter().find(named)
}

/// A value given on the command line for one option or via `--set <key>=<value>`, in command-line
/// order so a later override wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagValue {
    /// A dedicated flag from [`OPTIONS`], such as `--case-limit` or `--config-dir`.
    Option { key: String, value: String },
    /// A repeatable `--set <key>=<value>` override, parsed and typed against the schema.
    Set(String),
}

impl FlagValue {
    pub fn option(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Option {
            key: key.into(),
            value: value.into(),
        }
    }

    pub fn set(raw: impl Into<String>) -> Self {
        Self::Set(raw.into())
    }
}

/// The layer the environment sets: every listed variable that is present.
pub(in crate::config) fn env_layer(
    env: &BTreeMap<String, String>,
    words: Words,
) -> (Node, Vec<Diagnostic>) {
    let mut root = Node::empty_table();
    let mut faults = Vec::new();
    for opt in OPTIONS {
        for var in opt.vars() {
            let Some(value) = env.get(var) else {
                continue;
            };
            let source = Source::Env {
                var: var.to_owned(),
            };
            match words.key(opt) {
                Some(key) => insert(&mut root, key, value, source),
                None => faults.push(no_place(opt, &source)),
            }
        }
    }
    (root, faults)
}

/// The layer the flags set, plus every diagnostic found while parsing or checking each override.
pub(in crate::config) fn flag_layer(flags: &[FlagValue]) -> (Node, Vec<Diagnostic>) {
    let mut root = Node::empty_table();
    let mut faults = Vec::new();
    for f in flags {
        match f {
            FlagValue::Option { key, value } => {
                named(&mut root, (key, value), Words::Old, &mut faults);
            }
            FlagValue::Set(raw) => {
                // Validate each `--set` on its own before merging into `root`, so a later `--set`
                // on the same key cannot hide a bad value in an earlier one.
                let mut single = Node::empty_table();
                match super::set::apply(&mut single, raw) {
                    Ok(()) => {
                        numbers::read_one(&mut single);
                        let single_faults = if single.at(&["reserve"]).is_some() {
                            crate::config::build::check::global_layer(&single)
                        } else {
                            crate::config::build::check::project_layer(&single)
                        };
                        if single_faults.is_empty() {
                            let _ = super::set::apply(&mut root, raw);
                        } else {
                            faults.extend(single_faults);
                        }
                    }
                    Err(diag) => faults.push(*diag),
                }
            }
        }
    }
    (root, faults)
}

/// Puts the value of a flag of [`OPTIONS`] at its key.
pub(in crate::config) fn named(
    root: &mut Node,
    (key, value): (&str, &str),
    words: Words,
    faults: &mut Vec<Diagnostic>,
) {
    let Some(opt) = option(key) else {
        faults.push(Diagnostic::error(
            &codes::cli::INTERNAL,
            format!("`{key}` is not an option a flag can set"),
        ));
        return;
    };
    let source = Source::Flag {
        flag: opt.flag.to_owned(),
    };
    match words.key(opt) {
        Some(key) => insert(root, key, value, source),
        None => faults.push(no_place(opt, &source)),
    }
}

fn no_place(option: &OptionDef, source: &Source) -> Diagnostic {
    Diagnostic::error(
        &codes::config::BAD_VALUE,
        format!(
            "`{source}`: this project's config has no limit for every check, which `{}` would set",
            option.key
        ),
    )
}

/// Puts a string at a dotted key, making the tables on the way.
fn insert(root: &mut Node, key: &str, value: &str, source: Source) {
    let path: Vec<&str> = key.split('.').collect();
    let node = Node::new(Value::String(value.to_owned()), source.clone());
    let key_source = source;
    root.put(&path, Entry { key_source, node });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_and_flags_become_trees_with_their_source() {
        let env = BTreeMap::from([
            ("FASTGATE_TIER".to_owned(), "heavy".to_owned()),
            ("FASTGATE_OTHER".to_owned(), "x".to_owned()),
        ]);
        let (tree, _) = env_layer(&env, Words::Old);
        let tier = tree.at(&["general", "tier"]).expect("tier");
        assert_eq!(tier.value, Value::String("heavy".into()));
        assert_eq!(tier.source.to_string(), "env FASTGATE_TIER");
        assert!(tree.at(&["test", "budget"]).is_none());

        let flags = [FlagValue::option("checks.case-limit", "5s")];
        let (tree, faults) = flag_layer(&flags);
        assert!(faults.is_empty(), "{faults:?}");
        let budget = tree.at(&["test", "budget"]).expect("budget");
        assert_eq!(budget.source.to_string(), "flag --case-limit");
        let (_, bad_faults) = flag_layer(&[FlagValue::option("rule", "x")]);
        assert!(!bad_faults.is_empty());
    }

    #[test]
    fn a_variable_of_before_works_and_the_new_one_wins() {
        let old = ("FASTGATE_BUDGET".to_owned(), "1s".to_owned());
        let new = ("FASTGATE_CASE_LIMIT".to_owned(), "2s".to_owned());
        for (env, wins) in [
            (BTreeMap::from([old.clone()]), "1s"),
            (BTreeMap::from([old, new]), "2s"),
        ] {
            for (words, path) in [
                (Words::Old, ["test", "budget"]),
                (Words::New, ["checks", "case-limit"]),
            ] {
                let (tree, faults) = env_layer(&env, words);
                assert!(faults.is_empty(), "{faults:?}");
                let limit = tree.at(&path).expect("a limit");
                assert_eq!(limit.value, Value::String(wins.into()));
            }
        }
    }
}
