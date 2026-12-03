//! Lines of code: rows that hold a token other than a comment, so blank and comment lines never
//! count. A row of proven constant data, such as a row of a table of cases, is counted apart from
//! the steps, because a long table of cases is not a long test; a row that also holds anything
//! else is a step.

use crate::constant::is_constant;
use crate::find::children;
use crate::lang::Lang;
use std::collections::BTreeSet;
use tree_sitter::Node;

/// A constant literal spanning at least this many rows is data.
pub const DATA_ROWS: usize = 3;

/// One part of a file, measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Lines {
    /// Lines of code that are steps.
    pub steps: usize,
    /// Lines of code that hold only proven constant data: every token on the row lies inside a
    /// constant literal of at least [`DATA_ROWS`] rows.
    pub data: usize,
}

impl Lines {
    pub fn of(node: Node<'_>, lang: Lang, src: &[u8]) -> Self {
        let mut rows = Rows::default();
        sort(node, lang, src, false, &mut rows);
        let data = rows.data.difference(&rows.steps).count();
        Self {
            steps: rows.steps.len(),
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

/// The first row a token other than a comment covers.
pub(crate) fn first_code_row(node: Node<'_>) -> Option<usize> {
    if is_comment(node) {
        return None;
    }
    if node.child_count() == 0 {
        return Some(node.start_position().row);
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).find_map(first_code_row)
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

/// The rows of a part: those any step token covers, and those any data token covers.
#[derive(Default)]
struct Rows {
    steps: BTreeSet<usize>,
    data: BTreeSet<usize>,
}

/// Puts each token's rows with the steps or the data: data when it lies inside a constant literal
/// of at least [`DATA_ROWS`] rows.
fn sort(node: Node<'_>, lang: Lang, src: &[u8], in_data: bool, rows: &mut Rows) {
    if is_comment(node) {
        return;
    }
    let span = node.end_position().row + 1 - node.start_position().row;
    let in_data = in_data || (span >= DATA_ROWS && is_constant(node, lang, src));
    if node.child_count() == 0 {
        let target = if in_data {
            &mut rows.data
        } else {
            &mut rows.steps
        };
        target.extend(node.start_position().row..=node.end_position().row);
        return;
    }
    for child in children(node) {
        sort(child, lang, src, in_data, rows);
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
    }

    #[test]
    fn first_code_row_matches_the_first_measured_token() {
        for text in [
            "",
            "// comment",
            "\n/* one\n   two */\nfn f() {}",
            "/* a */\nfn {",
        ] {
            let tree = Lang::Rust.parse(text).expect("syntax tree");
            let root = tree.root_node();
            assert_eq!(first_code_row(root), code_rows(root).first().copied());
        }
    }

    #[test]
    fn a_table_of_constant_cases_is_data_and_the_rows_around_it_are_steps() {
        // `let cases = vec![` and `];` hold code beside the table, so they are steps.
        let rs = "fn a() {\n    let cases = vec![\n        (1, 2),\n        (3, 4),\n    ];\n    let short = [1, 2];\n}\n";
        assert_eq!(lines(Lang::Rust, rs), Lines { steps: 5, data: 2 });
        let ts = "test('a', () => {\n  const cases = [\n    { id: 1, name: 'x' },\n    { id: 2, name: 'y' },\n  ];\n  run(cases);\n});\n";
        assert_eq!(lines(Lang::TypeScript, ts), Lines { steps: 5, data: 2 });
        let py = "def test_a():\n    cases = {\n        'a': 1,\n        'b': 2,\n    }\n    run(cases)\n";
        assert_eq!(lines(Lang::Python, py), Lines { steps: 3, data: 3 });
    }

    #[test]
    fn a_table_that_calls_or_reads_a_variable_is_steps() {
        let rs =
            "fn a() {\n    let cases = vec![\n        (make(1), 2),\n        (3, 4),\n    ];\n}\n";
        assert_eq!(lines(Lang::Rust, rs), Lines { steps: 6, data: 0 });
        let ts = "test('a', () => {\n  const cases = [\n    { id: 1, user },\n    { id: 2, at: now() },\n  ];\n});\n";
        assert_eq!(lines(Lang::TypeScript, ts), Lines { steps: 6, data: 0 });
        let py = "def test_a():\n    cases = [\n        x * 2,\n        3,\n    ]\n";
        assert_eq!(lines(Lang::Python, py), Lines { steps: 5, data: 0 });
    }

    #[test]
    fn a_long_string_is_data_unless_it_interpolates() {
        let plain = "test('a', () => {\n  const t = `line one\nline two\nline three`;\n});\n";
        assert_eq!(lines(Lang::TypeScript, plain), Lines { steps: 4, data: 1 });
        let interpolated =
            "test('a', () => {\n  const t = `line ${one}\nline two\nline three`;\n});\n";
        assert_eq!(
            lines(Lang::TypeScript, interpolated),
            Lines { steps: 5, data: 0 }
        );
        let doc = "def a():\n    x = 1\n    \"\"\"a\n    b\n    c\"\"\"\n";
        assert_eq!(lines(Lang::Python, doc), Lines { steps: 2, data: 3 });
        let f = "def a():\n    x = f\"\"\"a {y}\n    b\n    c\"\"\"\n";
        assert_eq!(lines(Lang::Python, f), Lines { steps: 4, data: 0 });
    }
}
