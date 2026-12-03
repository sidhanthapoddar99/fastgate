//! Allowed exceptions: `fastgate: allow <rule>[, <rule>] -- <reason>` in a comment on the
//! test, in the comment lines right above it or among its attributes. An allow with no reason, or
//! naming no known rule, allows nothing and is itself a finding.

use crate::find::children;
use crate::measure::{code_rows, is_comment};
use crate::policy::Rule;
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Node;

const MARKER: &str = "fastgate: allow";

/// One allow comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allow {
    /// The comment's first row.
    pub row: usize,
    pub column: usize,
    /// The rule ids it names, as written.
    pub rules: Vec<String>,
    /// The text after `--`, when there is any.
    pub reason: Option<String>,
}

impl Allow {
    fn parse(comment: &str, row: usize, column: usize) -> Option<Self> {
        let rest = &comment[comment.find(MARKER)? + MARKER.len()..];
        let rest = rest.trim_end().trim_end_matches("*/");
        let (names, reason) = match rest.split_once("--") {
            Some((n, r)) => (n, Some(r.trim()).filter(|r| !r.is_empty())),
            None => (rest, None),
        };
        let rules = names
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect();
        Some(Self {
            row,
            column,
            rules,
            reason: reason.map(str::to_owned),
        })
    }

    /// What is wrong with it, or `None` when it is whole.
    pub fn problem(&self) -> Option<String> {
        if self.rules.is_empty() {
            return Some(format!("`{MARKER}` names no rule"));
        }
        if let Some(unknown) = self.rules.iter().find(|r| Rule::from_id(r).is_none()) {
            let known: Vec<&str> = Rule::ALL.iter().map(|r| r.id()).collect();
            return Some(format!(
                "`{unknown}` is no test-code rule; the rules are {}",
                known.join(", ")
            ));
        }
        if self.reason.is_none() {
            return Some(format!(
                "this allow gives no reason; write it as `{MARKER} {} -- <why this test needs it>`",
                self.rules.join(", ")
            ));
        }
        None
    }

    /// The known rules it names.
    pub fn named(&self) -> impl Iterator<Item = Rule> + '_ {
        self.rules.iter().filter_map(|r| Rule::from_id(r))
    }
}

/// Every allow comment in a file, and which rows hold only a comment.
#[derive(Default)]
pub struct Allows {
    by_row: BTreeMap<usize, Allow>,
    comment_only: BTreeSet<usize>,
}

impl Allows {
    pub(crate) fn for_file(root: Node<'_>, text: &str) -> Self {
        // An allow can only come from a comment containing this exact source literal.
        if !text.contains(MARKER) {
            return Self::default();
        }
        Self::new(root, text.as_bytes(), &code_rows(root))
    }

    pub fn new(root: Node<'_>, src: &[u8], code_rows: &BTreeSet<usize>) -> Self {
        let mut comments = Vec::new();
        collect(root, &mut comments);
        let mut by_row = BTreeMap::new();
        let mut comment_only = BTreeSet::new();
        for c in comments {
            let (start, end) = (c.start_position().row, c.end_position().row);
            comment_only.extend((start..=end).filter(|r| !code_rows.contains(r)));
            let text = c.utf8_text(src).unwrap_or("");
            if let Some(a) = Allow::parse(text, start, c.start_position().column) {
                by_row.insert(start, a);
            }
        }
        Self {
            by_row,
            comment_only,
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &Allow> {
        self.by_row.values()
    }

    /// Whether a whole allow on the part that starts at `head` and whose own code starts at
    /// `body` allows `rule`: an allow in the comment-only rows right above `head`, or on any row
    /// from `head` to `body`.
    pub fn allows(&self, rule: Rule, head: usize, body: usize) -> bool {
        let above = (0..head)
            .rev()
            .take_while(|r| self.comment_only.contains(r));
        above
            .chain(head..=body)
            .filter_map(|r| self.by_row.get(&r))
            .any(|a| a.problem().is_none() && a.named().any(|n| n == rule))
    }
}

fn collect<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    if is_comment(node) {
        out.push(node);
        return;
    }
    for child in children(node) {
        collect(child, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_allow_needs_a_known_rule_and_a_reason() {
        let whole = Allow::parse(
            "// fastgate: allow test-length, test-logic -- one table",
            3,
            4,
        )
        .expect("an allow");
        assert_eq!(whole.rules, ["test-length", "test-logic"]);
        assert_eq!(whole.reason.as_deref(), Some("one table"));
        assert_eq!(whole.problem(), None);
        let bare = Allow::parse("# fastgate: allow test-length", 0, 0).expect("an allow");
        assert!(bare.problem().expect("a problem").contains("no reason"));
        let empty = Allow::parse("/* fastgate: allow test-length -- */", 0, 0).expect("an allow");
        assert!(empty.problem().is_some());
        let unknown = Allow::parse("// fastgate: allow long -- why", 0, 0).expect("an allow");
        assert!(unknown.problem().expect("a problem").contains("`long`"));
        assert!(Allow::parse("// nothing here", 0, 0).is_none());
    }

    #[test]
    fn the_allow_marker_check_keeps_comment_placement() {
        use crate::lang::Lang;

        for (text, allowed) in [
            ("// no marker\n#[test]\nfn f() {}", false),
            (
                "const S: &str = \"fastgate: allow test-length -- literal\";\n#[test]\nfn f() {}",
                false,
            ),
            (
                "// fastgate: allow test-length -- one table\n#[test]\nfn f() {}",
                true,
            ),
        ] {
            let tree = Lang::Rust.parse(text).expect("syntax tree");
            let root = tree.root_node();
            let scan = Allows::for_file(root, text);
            assert_eq!(scan.allows(Rule::TestLength, 1, 2), allowed);
            let full = Allows::new(root, text.as_bytes(), &code_rows(root));
            assert!(scan.all().eq(full.all()));
        }
    }
}
