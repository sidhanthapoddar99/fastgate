//! Finds the recognized test declarations in a file: the tests each language's runner finds by
//! its default marks and file names.
//!
//! A static scan sees declarations, not the runner's collection, so it differs where the runner
//! is configured or the code builds tests at run time: a test glob or test name pattern set in the
//! runner's config, a test declared under another name (`const check = test`) or by a helper or a
//! macro (`proptest!`, a custom `#[my_test]`), one declaration the runner expands into many cases
//! (`#[rstest]` cases, `pytest.mark.parametrize`, `test.each`), and a test compiled out by a
//! `#[cfg(..)]` or one the runner skips (`test.skip`, `#[ignore]`), which is still read here.

mod js;
mod python;
mod rust;

use crate::lang::Lang;
use tree_sitter::{Node, Tree};

/// One test.
#[derive(Debug, Clone)]
pub struct Test<'t> {
    pub name: String,
    /// The whole test: Rust's function, Python's function, or the JavaScript test call.
    pub node: Node<'t>,
    /// What runs: the function body whose branches and loops are counted.
    pub body: Node<'t>,
    /// The test's first row, with its attributes or decorators; an allow comment sits above it.
    pub head_row: usize,
}

impl Test<'_> {
    /// The last row of the test's signature, where its own code opens: an allow from the head to
    /// here is on the whole test. Python's body starts at its first statement, which may sit below
    /// a comment, so the row is the end of whatever comes before the body.
    pub fn opening_row(&self) -> usize {
        let start = self.body.start_position().row;
        // A comment between the signature and the body belongs to the body's first statement.
        let mut before = self.body.prev_sibling();
        while let Some(p) = before.filter(|p| crate::measure::is_comment(*p)) {
            before = p.prev_sibling();
        }
        before.map_or(start, |p| p.end_position().row.min(start))
    }
}

/// A part of a file that is all test code but not one test: a Rust `#[cfg(test)]` module.
#[derive(Debug, Clone)]
pub struct TestModule<'t> {
    pub name: String,
    pub node: Node<'t>,
    pub head_row: usize,
}

/// Every test in the file, in source order, and in Rust every `#[cfg(test)]` module.
pub fn find<'t>(lang: Lang, tree: &'t Tree, src: &[u8]) -> (Vec<Test<'t>>, Vec<TestModule<'t>>) {
    let root = tree.root_node();
    match lang {
        Lang::Rust => rust::find(root, src),
        Lang::Python => (python::find(root, src), Vec::new()),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => (js::find(root, src), Vec::new()),
    }
}

/// The node's source text.
pub(crate) fn text<'s>(node: Node<'_>, src: &'s [u8]) -> &'s str {
    node.utf8_text(src).unwrap_or("")
}

/// The smallest test whose source holds the node.
pub(crate) fn innermost<'a, 't>(tests: &'a [Test<'t>], node: Node<'_>) -> Option<&'a Test<'t>> {
    tests
        .iter()
        .filter(|t| {
            t.node.start_byte() <= node.start_byte() && node.end_byte() <= t.node.end_byte()
        })
        .min_by_key(|t| t.node.end_byte() - t.node.start_byte())
}

/// The function a node is in: the nearest Rust `fn`, Python `def`, or JavaScript function,
/// arrow or method.
pub(crate) fn function_of(node: Node<'_>) -> Option<Node<'_>> {
    const KINDS: [&str; 8] = [
        "function_item",
        "function_definition",
        "function_declaration",
        "function_expression",
        "function",
        "arrow_function",
        "method_definition",
        "closure_expression",
    ];
    let mut at = node.parent();
    while let Some(n) = at {
        if KINDS.contains(&n.kind()) {
            return Some(n);
        }
        at = n.parent();
    }
    None
}

/// The text of a string literal with no interpolation, without its quotes and prefix.
pub(crate) fn literal(node: Node<'_>, src: &[u8]) -> Option<String> {
    let interpolates = children(node)
        .iter()
        .any(|c| matches!(c.kind(), "interpolation" | "template_substitution"));
    let raw = text(node, src);
    let ok = matches!(
        node.kind(),
        "string_literal" | "raw_string_literal" | "string" | "template_string"
    );
    if !ok || interpolates {
        return None;
    }
    let body = raw.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '#');
    let quotes: &[char] = &['"', '\'', '`', '#'];
    Some(body.trim_matches(quotes).to_owned())
}

/// The node's children, named or not, in order.
pub(crate) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

#[cfg(test)]
pub(crate) fn names(lang: Lang, src: &str) -> Vec<String> {
    let tree = lang.parse(src).expect("a tree");
    let (tests, _) = find(lang, &tree, src.as_bytes());
    tests.into_iter().map(|t| t.name).collect()
}
