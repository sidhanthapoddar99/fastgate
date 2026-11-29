//! Lines of code: rows that hold a token other than a comment, so blank and comment lines never
//! count. A literal data table, or a long string, is counted apart from the steps, because a
//! long table of cases is not a long test.

use crate::find::children;
use crate::lang::Lang;
use std::collections::BTreeSet;
use tree_sitter::Node;

/// A literal spanning at least this many rows is data.
pub const DATA_ROWS: usize = 3;

/// One part of a file, measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Lines {
    /// Lines of code that are steps.
    pub steps: usize,
    /// Lines of code inside literal data: sequence literals and strings of at least
    /// [`DATA_ROWS`] rows, after the row they start on.
    pub data: usize,
}

impl Lines {
    pub fn of(node: Node<'_>, lang: Lang, src: &[u8]) -> Self {
        let code = code_rows(node);
        let mut data_rows = BTreeSet::new();
        data(node, lang, src, &mut data_rows);
        let data = code.intersection(&data_rows).count();
        Self {
            steps: code.len() - data,
            data,
        }
    }

    pub fn total(self) -> usize {
        self.steps + self.data
    }
}

pub fn is_comment(node: Node<'_>) -> bool {
    node.kind().ends_with("comment")
}

/// The rows any token other than a comment covers.
pub fn code_rows(node: Node<'_>) -> BTreeSet<usize> {
    let mut rows = BTreeSet::new();
    leaves(node, &mut rows);
    rows
}

fn leaves(node: Node<'_>, rows: &mut BTreeSet<usize>) {
    if is_comment(node) {
        return;
    }
    if node.child_count() == 0 {
        rows.extend(node.start_position().row..=node.end_position().row);
        return;
    }
    for child in children(node) {
        leaves(child, rows);
    }
}

/// The rows inside the outermost literal data, each after the row the literal starts on.
fn data(node: Node<'_>, lang: Lang, src: &[u8], rows: &mut BTreeSet<usize>) {
    let (start, end) = (node.start_position().row, node.end_position().row);
    if end + 1 - start >= DATA_ROWS && is_data(node, lang, src) {
        rows.extend(start + 1..=end);
        return;
    }
    for child in children(node) {
        data(child, lang, src, rows);
    }
}

fn is_data(node: Node<'_>, lang: Lang, src: &[u8]) -> bool {
    match lang {
        Lang::Rust => match node.kind() {
            "array_expression" | "string_literal" | "raw_string_literal" => true,
            "macro_invocation" => node
                .child_by_field_name("macro")
                .is_some_and(|m| crate::find::text(m, src) == "vec"),
            _ => false,
        },
        Lang::Python => matches!(
            node.kind(),
            "list" | "tuple" | "set" | "string" | "concatenated_string"
        ),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            matches!(node.kind(), "array" | "string" | "template_string")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(lang: Lang, src: &str) -> Lines {
        let tree = lang.parse(src).expect("a tree");
        Lines::of(tree.root_node(), lang, src.as_bytes())
    }

    #[test]
    fn blank_and_comment_lines_do_not_count() {
        let src =
            "fn a() {\n\n    // one\n    /* two\n       three */\n    let x = 1; // trailing\n}\n";
        assert_eq!(lines(Lang::Rust, src), Lines { steps: 3, data: 0 });
        let py = "def a():\n    # one\n    x = 1\n\n    \"\"\"a\n    b\n    c\"\"\"\n";
        assert_eq!(lines(Lang::Python, py), Lines { steps: 3, data: 2 });
    }

    #[test]
    fn a_table_of_cases_is_data_not_steps() {
        let src = "fn a() {\n    let cases = vec![\n        (1, 2),\n        (3, 4),\n    ];\n    let short = [1, 2];\n}\n";
        assert_eq!(lines(Lang::Rust, src), Lines { steps: 4, data: 3 });
        let ts = "test('a', () => {\n  const cases = [\n    [1, 2],\n    [3, 4],\n  ];\n  run(cases);\n});\n";
        assert_eq!(lines(Lang::TypeScript, ts), Lines { steps: 4, data: 3 });
    }
}
