//! One `--set <key>=<value>`. Its name is the one that the files have, with dots, and its value is
//! read as YAML reads one without quotes.

use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use fastgate_diag::{Diagnostic, codes};

/// The machine's reserve, and the parts of it that one command may change.
const RESERVE: &str = "reserve";
const RESERVE_PARTS: &[&str] = &["cpu", "memory", "memory-floor"];

pub(in crate::config) struct Set {
    /// The name as it was typed, and its parts.
    pub(in crate::config) key: String,
    pub(in crate::config) parts: Vec<String>,
    pub(in crate::config) node: Node,
}

impl Set {
    pub(in crate::config) fn parse(raw: &str) -> fastgate_diag::Result<Self> {
        let Some((key, value)) = raw.split_once('=') else {
            // The text may be a value on its own, so it is not repeated.
            let why = "expected `<key>=<value>`, such as `--set checks.case-limit=10s`";
            return Err(bad_set("", why));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(bad_set(key, "key before `=` is empty"));
        }
        let parts = split_key(key).map_err(|why| bad_set(key, &why))?;
        let source = Source::Flag {
            flag: format!("--set {raw}"),
        };
        Ok(Self {
            key: key.to_owned(),
            parts,
            node: scalar(value.trim(), source),
        })
    }

    /// Whether it changes the reserve of the computer, which has no place in a project.
    pub(in crate::config) fn is_reserve(&self) -> bool {
        self.parts[0] == RESERVE
    }

    /// Puts the value at `path`.
    pub(in crate::config) fn put(&self, tree: &mut Node, path: &[&str]) {
        let key_source = self.node.source.clone();
        let node = self.node.clone();
        tree.put(path, Entry { key_source, node });
    }
}

/// The reserve that the overrides give, for this command alone. No pass counts it.
pub(in crate::config) fn reserve(sets: &[Set]) -> (Node, Vec<Diagnostic>) {
    let mut tree = Node::empty_table();
    let mut faults = Vec::new();
    for set in sets.iter().filter(|set| set.is_reserve()) {
        let field = match set.parts.as_slice() {
            [_, field] if RESERVE_PARTS.contains(&field.as_str()) => field,
            _ => {
                let key = &set.key;
                let why =
                    format!("`{key}` belongs to the computer; set it in the home's fastgate.yaml");
                faults.push(*bad_set(key, &why));
                continue;
            }
        };
        // A reserve is a text such as `25%`, so a bare number stays as it was typed.
        let mut node = set.node.clone();
        if let Some(text) = node.written.take() {
            node.value = Value::String(text);
        }
        let key_source = node.source.clone();
        let entry = Entry { key_source, node };
        let mut single = Node::empty_table();
        single.put(&[RESERVE, field], entry.clone());
        let check_faults = crate::config::build::check::global_layer(&single);
        if !check_faults.is_empty() {
            faults.extend(check_faults);
            continue;
        }
        tree.put(&[RESERVE, field], entry);
    }
    (tree, faults)
}

/// A value as YAML reads one without quotes.
fn scalar(text: &str, source: Source) -> Node {
    let value = match text {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => match text.parse() {
            Ok(number) => Value::Integer(number),
            Err(_) => return Node::new(Value::String(text.to_owned()), source),
        },
    };
    let mut node = Node::new(value, source);
    node.written = Some(text.to_owned());
    node
}

fn split_key(key: &str) -> Result<Vec<String>, String> {
    let malformed = || format!("malformed key `{key}`");
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = key.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '.' if current.is_empty() => return Err(malformed()),
            '.' => out.push(std::mem::take(&mut current)),
            '"' if !current.is_empty() => return Err(malformed()),
            '"' => {
                current = quoted(chars.by_ref())
                    .ok_or_else(|| format!("unterminated quoted segment in `{key}`"))?;
                if chars.peek().is_some_and(|next| *next != '.') {
                    return Err(format!("expected `.` after quoted segment in `{key}`"));
                }
            }
            '[' | ']' => return Err(format!("indexed key `{key}` is not supported in `--set`")),
            _ if c.is_whitespace() => return Err(format!("whitespace in key `{key}`")),
            _ => current.push(c),
        }
    }
    if current.is_empty() {
        return Err(malformed());
    }
    out.push(current);
    Ok(out)
}

/// The text up to the closing quote, or `None` when there is none or it is empty.
fn quoted(mut chars: impl Iterator<Item = char>) -> Option<String> {
    let mut text = String::new();
    loop {
        match chars.next()? {
            '"' => return (!text.is_empty()).then_some(text),
            c => text.push(c),
        }
    }
}

/// Names the refused key and never its value, because a report and the history keep the refusal and
/// the value can hold a secret in a form no name marks: a table, a list or a command line.
pub(in crate::config) fn bad_set(key: &str, why: &str) -> Box<Diagnostic> {
    let flag = if key.is_empty() {
        "`--set`".to_owned()
    } else {
        format!("`--set {key}`")
    };
    Box::new(Diagnostic::error(
        &codes::config::BAD_SET,
        format!("{flag}: {why}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_override_names_its_key_and_never_its_value() {
        for (raw, named) in [
            ("api..env=s3cr3t-value", "`--set api..env`: "),
            ("api.env[0]=s3cr3t-value", "`--set api.env[0]`: "),
            ("api.\"env=s3cr3t-value", "`--set api.\"env`: "),
            ("=s3cr3t-value", "`--set`: "),
            ("s3cr3t-value", "`--set`: "),
        ] {
            let Err(refused) = Set::parse(raw) else {
                panic!("{raw} was taken");
            };
            assert!(refused.cause.starts_with(named), "{}", refused.cause);
            assert!(!format!("{refused:?}").contains("s3cr3t"), "{refused:?}");
        }
        let machine = ["reserve.warp=s3cr3t-value", "reserve=s3cr3t-value"];
        let sets = machine.map(|raw| Set::parse(raw).expect("a name and a value"));
        let (tree, faults) = reserve(&sets);
        assert!(tree.is_empty_table() && faults.len() == 2, "{faults:?}");
        assert!(!format!("{faults:?}").contains("s3cr3t"), "{faults:?}");
    }

    #[test]
    fn a_reserve_keeps_the_text_that_was_typed() {
        let sets = ["reserve.cpu=2", "checks.fail-fast=false"];
        let sets = sets.map(|raw| Set::parse(raw).expect("a name and a value"));
        let (tree, faults) = reserve(&sets);
        assert!(faults.is_empty(), "{faults:?}");
        let cpu = tree.at(&[RESERVE, "cpu"]).expect("a reserve");
        assert_eq!(cpu.value, Value::String("2".into()));
        assert_eq!(sets[1].node.value, Value::Bool(false));
        assert!(tree.at(&["checks"]).is_none());
    }
}
