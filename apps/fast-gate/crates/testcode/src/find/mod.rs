//! Finds the tests in a file by each language's own marks, as its runner finds them.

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
