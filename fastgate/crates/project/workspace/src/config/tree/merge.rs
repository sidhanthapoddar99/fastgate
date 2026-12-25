//! Merges one config tree into another, keeping the source of every value.
//!
//! Tables merge key by key at every depth. An array or a plain value is one leaf: it is never
//! merged element by element. Rules, skipped cases and accepted
//! vulnerabilities join across layers.

use crate::config::tree::{Node, Value, join_key};
use fastgate_diag::{Diagnostic, codes};

/// How two layers combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Parts of one config, such as the project file and its includes. A leaf set in both is an
    /// error, because which should win is not written down. Joined lists put the base first.
    Disjoint,
    /// A higher layer over a lower one, such as the extra JSON over the project file. The top's
    /// leaf wins. Its entries go first in joined lists, because the first matching rule wins.
    Over,
}

/// The keys whose lists join instead of being replaced.
const JOINED: &[&str] = &["rule", "skip", "vulnerabilities.accept"];

/// Merges `top` into `base`. Faults (only under [`Policy::Disjoint`]) are pushed to `faults`.
pub fn merge(base: &mut Node, top: Node, policy: Policy, faults: &mut Vec<Diagnostic>) {
    merge_at(base, top, policy, "", faults);
}

fn merge_at(base: &mut Node, top: Node, policy: Policy, key: &str, faults: &mut Vec<Diagnostic>) {
    match (&mut base.value, top.value) {
        (Value::Table(b), Value::Table(t)) => {
            for (name, entry) in t.entries {
                let child = join_key(key, &name);
                match b.entries.get_mut(&name) {
                    Some(existing) => {
                        merge_at(&mut existing.node, entry.node, policy, &child, faults)
                    }
                    None => {
                        b.entries.insert(name, entry);
                    }
                }
            }
        }
        (Value::Array(b), Value::Array(mut t)) if JOINED.contains(&key) => match policy {
            Policy::Disjoint => b.append(&mut t),
            Policy::Over => {
                t.append(b);
                *b = t;
            }
        },
        (_, value) => {
            let top = Node {
                value,
                source: top.source,
                local_index: top.local_index,
                original_key: top.original_key,
                written: top.written,
            };
            merge_leaf(base, top, policy, key, faults);
        }
    }
}

/// A leaf set in both: the top replaces it, or, between parts of one config, it is an error.
fn merge_leaf(base: &mut Node, top: Node, policy: Policy, key: &str, faults: &mut Vec<Diagnostic>) {
    match policy {
        Policy::Over => *base = top,
        Policy::Disjoint => {
            let diag = Diagnostic::error(
                &codes::config::SET_TWICE,
                format!("`{key}` is set in two project files"),
            )
            .note(format!("first set at {}", base.source));
            faults.push(top.source.place(diag, key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tree::toml_doc;
    use std::path::Path;

    fn doc(text: &str, file: &str) -> Node {
        toml_doc::parse(text, Path::new(file)).expect("parses")
    }

    fn rule_paths(n: &Node) -> Vec<String> {
        let Some(Value::Array(rules)) = n.at(&["rule"]).map(|r| &r.value) else {
            return Vec::new();
        };
        rules
            .iter()
            .map(|r| match &r.at(&["paths", "0"]).expect("path").value {
                Value::String(s) => s.clone(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn disjoint_parts_join_rules_and_refuse_a_leaf_set_twice() {
        let mut base = doc(
            "[[rule]]\npaths = [\"a\"]\nignore = true\n[defaults]\ntier = \"fast\"\n",
            "main.toml",
        );
        let part = doc(
            "[[rule]]\npaths = [\"b\"]\nignore = true\n[defaults]\ntier = \"heavy\"\nbudget = \"1s\"\n",
            "part.toml",
        );
        let mut faults = Vec::new();
        merge(&mut base, part, Policy::Disjoint, &mut faults);
        assert_eq!(rule_paths(&base), ["a", "b"]);
        assert_eq!(faults.len(), 1);
        assert_eq!(faults[0].code.id, "FG2019");
        assert_eq!(
            faults[0].location.as_ref().map(|l| l.file.clone()),
            Some("part.toml".into())
        );
        assert_eq!(faults[0].notes, ["first set at main.toml:5:8"]);
        // The budget from the part is merged in, with its own source.
        let budget = base.at(&["defaults", "budget"]).expect("budget");
        assert_eq!(budget.source.to_string(), "part.toml:6:10");
    }

    #[test]
    fn a_higher_layer_wins_and_its_rules_go_first() {
        let mut base = doc(
            "[[rule]]\npaths = [\"a\"]\nignore = true\n[defaults]\ntier = \"fast\"\n",
            "main.toml",
        );
        let top = doc(
            "[[rule]]\npaths = [\"b\"]\nignore = true\n[defaults]\ntier = \"heavy\"\n",
            "top.toml",
        );
        let mut faults = Vec::new();
        merge(&mut base, top, Policy::Over, &mut faults);
        assert!(faults.is_empty());
        assert_eq!(rule_paths(&base), ["b", "a"]);
        let tier = base.at(&["defaults", "tier"]).expect("tier");
        assert_eq!(tier.value, Value::String("heavy".into()));
        assert_eq!(tier.source.to_string(), "top.toml:5:8");
    }
}
