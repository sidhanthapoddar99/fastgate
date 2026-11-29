//! The options a `FASTGATE_*` environment variable or a command-line flag can set, and the trees
//! those layers become. Only the keys listed here are read from either.

use crate::tree::source::Source;
use crate::tree::{Entry, Node, Table, Value};
use fast_gate_diag::{Diagnostic, codes};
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

pub const OPTIONS: &[OptionDef] = &[
    OptionDef {
        key: "defaults.tier",
        env: "FASTGATE_TIER",
        flag: "--tier",
    },
    OptionDef {
        key: "defaults.budget",
        env: "FASTGATE_BUDGET",
        flag: "--budget",
    },
];

/// The variable that names the project file, as `--config` does.
pub const CONFIG_ENV: &str = "FASTGATE_CONFIG";

/// The variable that moves fast-gate's home, and with it the global config.
pub const HOME_ENV: &str = "FASTGATE_HOME";

/// The option with this dotted key.
pub fn option(key: &str) -> Option<&'static OptionDef> {
    OPTIONS.iter().find(|o| o.key == key)
}

/// A value given on the command line for one option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagValue {
    /// The dotted config key, one of [`OPTIONS`].
    pub key: String,
    pub value: String,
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

/// The layer the flags set. A key outside [`OPTIONS`] is an error in the caller.
pub fn flag_layer(flags: &[FlagValue]) -> Result<Node, Diagnostic> {
    let mut root = empty();
    for f in flags {
        let opt = option(&f.key).ok_or_else(|| {
            Diagnostic::error(
                &codes::cli::INTERNAL,
                format!("`{}` is not an option a flag can set", f.key),
            )
        })?;
        let source = Source::Flag {
            flag: opt.flag.to_owned(),
        };
        insert(&mut root, opt.key, &f.value, source);
    }
    Ok(root)
}

fn empty() -> Node {
    Node {
        value: Value::Table(Table::default()),
        source: Source::Default,
    }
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
                node: Node {
                    value: Value::Table(Table::default()),
                    source: source.clone(),
                },
            });
        if leaf {
            entry.node = Node {
                value: Value::String(value.to_owned()),
                source: source.clone(),
            };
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
        let tier = tree.at(&["defaults", "tier"]).expect("tier");
        assert_eq!(tier.value, Value::String("heavy".into()));
        assert_eq!(tier.source.to_string(), "env FASTGATE_TIER");
        assert!(tree.at(&["defaults", "budget"]).is_none());

        let flags = [FlagValue {
            key: "defaults.budget".into(),
            value: "5s".into(),
        }];
        let tree = flag_layer(&flags).expect("known key");
        let budget = tree.at(&["defaults", "budget"]).expect("budget");
        assert_eq!(budget.source.to_string(), "flag --budget");
        assert!(
            flag_layer(&[FlagValue {
                key: "rule".into(),
                value: "x".into()
            }])
            .is_err()
        );
    }
}
