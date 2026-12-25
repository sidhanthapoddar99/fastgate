//! Merges one config tree into another, keeping the source of every value.
//!
//! Tables merge key by key at every depth. An array or a plain value is one leaf: it is never
//! merged element by element. Skipped cases and accepted vulnerabilities join across layers.

use crate::config::tree::{Node, Value, join_key};

/// The keys whose lists join instead of being replaced.
const JOINED: &[&str] = &["skip", "vulnerabilities.accept"];

/// Merges `top`, a higher layer, over `base`. The top's leaf wins. Its entries go first in joined
/// lists.
pub fn merge(base: &mut Node, top: Node) {
    merge_at(base, top, "");
}

fn merge_at(base: &mut Node, top: Node, key: &str) {
    match (&mut base.value, top.value) {
        (Value::Table(b), Value::Table(t)) => {
            for (name, entry) in t.entries {
                let child = join_key(key, &name);
                match b.entries.get_mut(&name) {
                    Some(existing) => merge_at(&mut existing.node, entry.node, &child),
                    None => {
                        b.entries.insert(name, entry);
                    }
                }
            }
        }
        (Value::Array(b), Value::Array(mut t)) if JOINED.contains(&key) => {
            t.append(b);
            *b = t;
        }
        (_, value) => *base = Node { value, ..top },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tree::yaml_doc;
    use std::path::Path;

    fn doc(text: &str, file: &str) -> Node {
        yaml_doc::parse_file(text, Path::new(file)).expect("parses")
    }

    fn cases(n: &Node) -> Vec<String> {
        let Some(Value::Array(skips)) = n.at(&["skip"]).map(|skips| &skips.value) else {
            return Vec::new();
        };
        skips
            .iter()
            .map(|skip| match &skip.at(&["case"]).expect("case").value {
                Value::String(s) => s.clone(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_higher_layer_wins_and_its_skips_go_first() {
        let mut base = doc(
            "skip:\n  - case: a\n    reason: r\nchecks:\n  limit: 1s\n",
            "main.yaml",
        );
        let top = doc(
            "skip:\n  - case: b\n    reason: r\nchecks:\n  limit: 2s\n  parallel: false\n",
            "top.yaml",
        );
        merge(&mut base, top);
        assert_eq!(cases(&base), ["b", "a"]);
        let limit = base.at(&["checks", "limit"]).expect("limit");
        assert_eq!(limit.value, Value::String("2s".into()));
        assert_eq!(limit.source.to_string(), "top.yaml:5:10");
        // What only the top sets is merged in, with its own source.
        let parallel = base.at(&["checks", "parallel"]).expect("parallel");
        assert_eq!(parallel.source.to_string(), "top.yaml:6:13");
    }
}
