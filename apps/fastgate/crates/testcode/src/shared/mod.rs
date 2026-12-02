//! State that breaks parallel runs and many worktrees: a fixed port bound or connected to, a
//! file written at a fixed path outside a temporary folder the test owns, a change to the
//! process's environment that nothing restores, and a fixed database name on a shared server.
//! Each finding names what collides and the fix. Only what the code spells with literals is
//! judged: a port, a path or a name built at run time is passed over, because it may well be
//! unique. A heuristic, so these rules warn at most.

mod advice;
mod db;
mod env;
mod path;
mod port;

use crate::find::{Test, children, innermost, text};
use crate::lang::Lang;
use crate::policy::Rule;
use tree_sitter::Node;

/// How a test touches the shared thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Act {
    /// Takes it for itself: binds a port, writes a file, runs DDL on a database.
    Takes,
    /// Uses what something else holds: connects to a port or a database.
    Reaches,
    /// Changes process-wide state: the environment or the working directory.
    Changes,
}

/// One use of shared state, in the tree it was found in.
struct Hit<'t> {
    rule: Rule,
    act: Act,
    /// What collides, for people: `port 8420`, `/tmp/x.png`, `PATH`, `studio_test`.
    what: String,
    /// Where the path lands, for `test-shared-path`: the shared temp folder, the home, a fixed
    /// absolute path, or the working directory.
    place: Option<path::Spot>,
    call: String,
    node: Node<'t>,
}

/// One use of shared state in test code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub rule: Rule,
    pub act: Act,
    pub what: String,
    pub place: Option<path::Spot>,
    pub call: String,
    pub lang: Lang,
    /// 1-based.
    pub line: u32,
    pub column: u32,
    /// The test it is in; `None` in a helper.
    pub test: Option<String>,
    /// The 0-based row of the use, and the head and body rows of its test, for allow comments.
    pub row: usize,
    pub test_rows: Option<(usize, usize)>,
}

pub use path::Spot;

/// Every use of shared state in `scopes`, the parts of the file that are test code.
pub fn find(
    lang: Lang,
    path: &str,
    src: &[u8],
    scopes: &[Node<'_>],
    tests: &[Test<'_>],
) -> Vec<Share> {
    let mut hits = Vec::new();
    for scope in scopes {
        walk(*scope, lang, src, &mut hits);
    }
    let mut writes = Vec::new();
    for scope in scopes {
        env::writes(*scope, lang, src, &mut writes);
    }
    // A helper run as its own process changes only that process's environment.
    if !runs_as_script(lang, path, src) {
        hits.extend(env::unrestored(&writes));
    }
    hits.into_iter().map(|h| place(h, lang, tests)).collect()
}

fn walk<'t>(node: Node<'t>, lang: Lang, src: &[u8], out: &mut Vec<Hit<'t>>) {
    out.extend(port::detect(node, lang, src));
    out.extend(path::detect(node, lang, src));
    out.extend(db::detect(node, lang, src));
    for child in children(node) {
        walk(child, lang, src, out);
    }
}

fn place(hit: Hit<'_>, lang: Lang, tests: &[Test<'_>]) -> Share {
    let test = innermost(tests, hit.node);
    let at = hit.node.start_position();
    let one = |n: usize| u32::try_from(n + 1).unwrap_or(u32::MAX);
    Share {
        rule: hit.rule,
        act: hit.act,
        what: hit.what,
        place: hit.place,
        call: hit.call,
        lang,
        line: one(at.row),
        column: one(at.column),
        test: test.map(|t| t.name.clone()),
        row: at.row,
        test_rows: test.map(|t| (t.head_row, t.opening_row())),
    }
}

/// Whether a helper, not a test file, runs as a program of its own: a Python `__main__` guard,
/// or JavaScript that reads its command line, checks `import.meta.main`, or exports nothing, so
/// no test can import it.
fn runs_as_script(lang: Lang, path: &str, src: &[u8]) -> bool {
    let text = String::from_utf8_lossy(src);
    let marks: &[&str] = match lang {
        Lang::Python => &["__name__ == \"__main__\"", "__name__ == '__main__'"],
        Lang::Rust => &[],
        _ => &["process.argv", "Bun.argv", "import.meta.main"],
    };
    let exports_nothing = lang.is_js() && !text.contains("export ");
    !lang.may_hold_tests(path) && (exports_nothing || marks.iter().any(|m| text.contains(m)))
}

/// The callee's last name: `bind` for `TcpListener::bind`, `serve` for `Bun.serve`.
fn last_name(callee: &str) -> &str {
    callee.rsplit([':', '.']).next().unwrap_or(callee)
}

/// A call's callee text and its arguments, for a call or a `new` in any of the languages.
fn call_parts<'t, 's>(node: Node<'t>, src: &'s [u8]) -> Option<(&'s str, Node<'t>)> {
    let callee = match node.kind() {
        "call_expression" | "call" => node.child_by_field_name("function")?,
        "new_expression" => node.child_by_field_name("constructor")?,
        _ => return None,
    };
    Some((text(callee, src), node.child_by_field_name("arguments")?))
}

/// A call's callee as a finding names it, with each argument list in its chain written `(..)`, so a
/// message never quotes a value passed on the way, such as a token given to a client factory.
fn callee_shape(call: Node<'_>, src: &[u8]) -> String {
    let callee = call
        .child_by_field_name("function")
        .or_else(|| call.child_by_field_name("constructor"));
    callee.map_or_else(String::new, |c| shape(c, src))
}

fn shape(node: Node<'_>, src: &[u8]) -> String {
    match node.kind() {
        "call_expression" | "call" => {
            let callee = node
                .child_by_field_name("function")
                .map_or_else(String::new, |f| shape(f, src));
            format!("{callee}(..)")
        }
        "member_expression" | "attribute" | "field_expression" => {
            let object = node
                .child_by_field_name("object")
                .or_else(|| node.child_by_field_name("value"));
            let field = node
                .child_by_field_name("property")
                .or_else(|| node.child_by_field_name("attribute"))
                .or_else(|| node.child_by_field_name("field"));
            let object = object.map_or_else(String::new, |o| shape(o, src));
            format!("{object}.{}", field.map_or("", |f| text(f, src)))
        }
        "identifier" | "scoped_identifier" | "property_identifier" | "this" | "self" => {
            text(node, src).to_owned()
        }
        _ => "..".to_owned(),
    }
}

/// The named arguments of an argument list, in order.
fn args(list: Node<'_>) -> Vec<Node<'_>> {
    children(list)
        .into_iter()
        .filter(|n| n.is_named())
        .collect()
}

/// Every node under `node`, itself included, depth first.
fn under(node: Node<'_>) -> Vec<Node<'_>> {
    let mut out = vec![node];
    let mut i = 0;
    while i < out.len() {
        let next = children(out[i]);
        out.extend(next);
        i += 1;
    }
    out
}

impl Share {
    /// How likely it is to collide: taking a shared thing first, then reaching it, then a
    /// process-wide change; within one act, a database or a port before a path.
    pub fn weight(&self) -> (Act, u8) {
        let kind = match self.rule {
            Rule::TestSharedDatabase => 0,
            Rule::TestFixedPort => 1,
            Rule::TestSharedPath => 2,
            _ => 3,
        };
        (self.act, kind)
    }

    /// The finding's message: what collides, why, and the fix.
    pub fn message(&self) -> String {
        advice::message(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_callee_is_named_without_its_arguments() {
        let src = "make(token=\"x\").connect((\"h\", 1))\n";
        let tree = Lang::Python.parse(src).expect("tree");
        let call = under(tree.root_node())
            .into_iter()
            .find(|n| n.kind() == "call")
            .expect("call");
        assert_eq!(callee_shape(call, src.as_bytes()), "make(..).connect");
    }
}
