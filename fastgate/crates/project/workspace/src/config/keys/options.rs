//! The options a `FASTGATE_*` environment variable or a command-line flag can set, and the trees
//! those layers become. Only the keys listed here are read from either.

use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Table, Value};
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
}

/// The machine settings directory, resolved before the machine file is read.
pub const CONFIG_DIR: OptionDef = OptionDef {
    key: "config-dir",
    env: env::CONFIG_DIR_ENV,
    flag: "--config-dir",
};

pub const OPTIONS: &[OptionDef] = &[
    OptionDef {
        key: "general.tier",
        env: env::TIER_ENV,
        flag: "--tier",
    },
    OptionDef {
        key: "test.budget",
        env: env::BUDGET_ENV,
        flag: "--budget",
    },
    CONFIG_DIR,
];

/// The option with this dotted key (accepting legacy aliases during the transition).
pub fn option(key: &str) -> Option<&'static OptionDef> {
    let canonical = crate::config::load::migrate::canonical_key(key);
    let lookup = canonical.as_deref().unwrap_or(key);
    OPTIONS.iter().find(|o| o.key == lookup)
}

/// A value given on the command line for one option or via `--set <key>=<value>`, in command-line
/// order so a later override wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagValue {
    /// A dedicated flag from [`OPTIONS`] (`--tier`, `--budget`, `--config-dir`).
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
pub fn env_layer(env: &BTreeMap<String, String>) -> Node {
    let mut root = empty();
    for opt in OPTIONS {
        if let Some(value) = env.get(opt.env) {
            let source = Source::Env {
                var: opt.env.to_owned(),
            };
            insert(&mut root, opt.key, value, source);
        }
    }
    root
}

/// The layer the flags set, plus every diagnostic found while parsing or checking each override.
pub fn flag_layer(flags: &[FlagValue]) -> (Node, Vec<Diagnostic>) {
    let mut root = empty();
    let mut faults = Vec::new();
    for f in flags {
        match f {
            FlagValue::Option { key, value } => match option(key) {
                Some(opt) => {
                    let source = Source::Flag {
                        flag: opt.flag.to_owned(),
                    };
                    insert(&mut root, opt.key, value, source);
                }
                None => faults.push(Diagnostic::error(
                    &codes::cli::INTERNAL,
                    format!("`{key}` is not an option a flag can set"),
                )),
            },
            FlagValue::Set(raw) => {
                // Validate each `--set` on its own before merging into `root`, so a later `--set`
                // on the same key cannot hide a bad value in an earlier one.
                let mut single = empty();
                match super::set::apply(&mut single, raw) {
                    Ok(()) => {
                        let single_faults = crate::config::build::check::project_layer(&single);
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

fn empty() -> Node {
    Node::new(Value::Table(Table::default()), Source::Default)
}

/// Puts a string at a dotted key, making the tables on the way.
fn insert(root: &mut Node, key: &str, value: &str, source: Source) {
    let mut node = root;
    let mut parts = key.split('.').peekable();
    while let Some(part) = parts.next() {
        let Value::Table(table) = &mut node.value else {
            return;
        };
        let leaf = parts.peek().is_none();
        let entry = table
            .entries
            .entry(part.to_owned())
            .or_insert_with(|| Entry {
                key_source: source.clone(),
                node: Node::new(Value::Table(Table::default()), source.clone()),
            });
        if leaf {
            entry.node = Node::new(Value::String(value.to_owned()), source.clone());
            return;
        }
        node = &mut entry.node;
    }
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
        let tree = env_layer(&env);
        let tier = tree.at(&["general", "tier"]).expect("tier");
        assert_eq!(tier.value, Value::String("heavy".into()));
        assert_eq!(tier.source.to_string(), "env FASTGATE_TIER");
        assert!(tree.at(&["test", "budget"]).is_none());

        let flags = [FlagValue::option("test.budget", "5s")];
        let (tree, faults) = flag_layer(&flags);
        assert!(faults.is_empty(), "{faults:?}");
        let budget = tree.at(&["test", "budget"]).expect("budget");
        assert_eq!(budget.source.to_string(), "flag --budget");
        let (_, bad_faults) = flag_layer(&[FlagValue::option("rule", "x")]);
        assert!(!bad_faults.is_empty());
    }
}
