//! The options a `FASTGATE_*` environment variable or a command-line flag can set, and the trees
//! those layers become. Only the keys listed here are read from either.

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
}

/// The machine settings directory, resolved before the machine file is read.
pub const CONFIG_DIR: OptionDef = OptionDef {
    key: "config-dir",
    env: env::CONFIG_DIR_ENV,
    flag: "--config-dir",
};

pub const OPTIONS: &[OptionDef] = &[
    OptionDef {
        key: "checks.case-limit",
        env: env::CASE_LIMIT_ENV,
        flag: "--case-limit",
    },
    OptionDef {
        key: "checks.limit",
        env: env::LIMIT_ENV,
        flag: "--limit",
    },
    CONFIG_DIR,
];

/// The option with this dotted key.
pub fn option(key: &str) -> Option<&'static OptionDef> {
    OPTIONS.iter().find(|option| option.key == key)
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
pub(in crate::config) fn env_layer(env: &BTreeMap<String, String>) -> Node {
    let mut root = Node::empty_table();
    for option in OPTIONS {
        if let Some(value) = env.get(option.env) {
            let var = option.env.to_owned();
            insert(&mut root, option.key, value, Source::Env { var });
        }
    }
    root
}

/// Puts the value of a flag of [`OPTIONS`] at its key.
pub(in crate::config) fn named(
    root: &mut Node,
    key: &str,
    value: &str,
) -> fastgate_diag::Result<()> {
    let Some(option) = option(key) else {
        let why = format!("`{key}` is not an option a flag can set");
        return Err(Diagnostic::error(&codes::cli::INTERNAL, why).boxed());
    };
    let flag = option.flag.to_owned();
    insert(root, option.key, value, Source::Flag { flag });
    Ok(())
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
            ("FASTGATE_LIMIT".to_owned(), "9m".to_owned()),
            ("FASTGATE_OTHER".to_owned(), "x".to_owned()),
        ]);
        let tree = env_layer(&env);
        let limit = tree.at(&["checks", "limit"]).expect("a limit");
        assert_eq!(limit.value, Value::String("9m".into()));
        assert_eq!(limit.source.to_string(), "env FASTGATE_LIMIT");
        assert!(tree.at(&["checks", "case-limit"]).is_none());

        let mut tree = Node::empty_table();
        named(&mut tree, "checks.case-limit", "5s").expect("an option");
        let limit = tree.at(&["checks", "case-limit"]).expect("a limit");
        assert_eq!(limit.source.to_string(), "flag --case-limit");
        assert!(named(&mut tree, "checks", "x").is_err());
    }
}
