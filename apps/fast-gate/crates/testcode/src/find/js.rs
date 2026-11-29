//! TypeScript and JavaScript, as bun, vitest and Playwright run them: a call of `test` or `it`, or
//! of a chain on them of test words such as `test.skip`, `it.only` or `test.each(table)`, that is
//! given a function, or the name of a function the file declares. The test is the call; its body is
//! the function's. A chain with any other word, such as Playwright's `test.describe` or a hook such
//! as `test.beforeEach`, is no test, and the tests inside it are still found.

use super::{Test, children, text};
use tree_sitter::Node;

const TEST_CALLS: [&str; 2] = ["test", "it"];

/// The words a test call's chain may hold and stay one test.
const TEST_WORDS: [&str; 14] = [
    "skip",
    "only",
    "each",
    "todo",
    "concurrent",
    "failing",
    "serial",
    "fixme",
    "slow",
    "fail",
    "if",
    "skipIf",
    "runIf",
    "sequential",
];

pub fn find<'t>(root: Node<'t>, src: &[u8]) -> Vec<Test<'t>> {
    let mut tests = Vec::new();
    walk(root, src, &mut tests);
    tests
}

fn walk<'t>(node: Node<'t>, src: &[u8], tests: &mut Vec<Test<'t>>) {
    if node.kind() == "call_expression"
        && let Some(test) = test_call(node, src, root_of(node))
    {
        tests.push(test);
        return;
    }
    for child in children(node) {
        walk(child, src, tests);
    }
}

fn test_call<'t>(call: Node<'t>, src: &[u8], program: Node<'t>) -> Option<Test<'t>> {
    let callee = call.child_by_field_name("function")?;
    let mut words = Vec::new();
    let first = chain(callee, src, &mut words);
    if !TEST_CALLS.contains(&first) || !words.iter().all(|w| TEST_WORDS.contains(w)) {
        return None;
    }
    let args = children(call.child_by_field_name("arguments")?);
    let given = args.iter().rev().find(|a| {
        matches!(
            a.kind(),
            "arrow_function" | "function_expression" | "function" | "identifier"
        )
    })?;
    let body = match given.kind() {
        "identifier" => declared(program, text(*given, src), src).unwrap_or(call),
        _ => given.child_by_field_name("body")?,
    };
    let name = args
        .iter()
        .find(|a| matches!(a.kind(), "string" | "template_string"))
        .map_or_else(String::new, |s| unquote(text(*s, src)));
    Some(Test {
        name,
        node: call,
        body,
        head_row: call.start_position().row,
    })
}

/// The name a callee chain starts from, `test` for `test.each([..])` or `test.skip`, with each
/// property word of the chain after it added to `words`.
fn chain<'s>(node: Node<'_>, src: &'s [u8], words: &mut Vec<&'s str>) -> &'s str {
    match node.kind() {
        "identifier" => text(node, src),
        "member_expression" => {
            let first = node
                .child_by_field_name("object")
                .map_or("", |o| chain(o, src, words));
            words.extend(node.child_by_field_name("property").map(|p| text(p, src)));
            first
        }
        "call_expression" => node
            .child_by_field_name("function")
            .map_or("", |f| chain(f, src, words)),
        _ => "",
    }
}

/// The program node above `node`.
fn root_of(node: Node<'_>) -> Node<'_> {
    let mut at = node;
    while let Some(up) = at.parent() {
        at = up;
    }
    at
}

/// The body of the function `name` the program declares at its top: a function declaration, or a
/// `const` bound to a function or an arrow.
fn declared<'t>(program: Node<'t>, name: &str, src: &[u8]) -> Option<Node<'t>> {
    for item in children(program) {
        let item = if item.kind() == "export_statement" {
            item.child_by_field_name("declaration").unwrap_or(item)
        } else {
            item
        };
        let named = |n: Node<'_>| {
            n.child_by_field_name("name")
                .is_some_and(|i| text(i, src) == name)
        };
        match item.kind() {
            "function_declaration" if named(item) => return item.child_by_field_name("body"),
            "lexical_declaration" | "variable_declaration" => {
                let bound = children(item)
                    .into_iter()
                    .find(|d| d.kind() == "variable_declarator" && named(*d));
                if let Some(f) = bound.and_then(|d| d.child_by_field_name("value")) {
                    return f.child_by_field_name("body");
                }
            }
            _ => {}
        }
    }
    None
}

fn unquote(s: &str) -> String {
    s.trim_matches(|c| c == '\'' || c == '"' || c == '`')
        .to_owned()
}

#[cfg(test)]
mod tests {
    use crate::find::names;
    use crate::lang::Lang;

    #[test]
    fn a_chain_with_another_word_is_a_group_or_a_hook() {
        let src = "test.describe('g', () => {\n  test.beforeEach(() => {});\n  test.extend({})('x', () => {});\n  test.only('a', () => {});\n});\n\
                   function named() {}\ntest('n', named);\n";
        assert_eq!(names(Lang::TypeScript, src), ["a", "n"]);
    }

    #[test]
    fn a_test_is_a_test_or_it_call_given_a_function() {
        let src = "import { test, it, describe } from 'bun:test';\n\
                   test('a', () => { expect(1).toBe(1); });\n\
                   describe('group', () => {\n  it('b', async function () {});\n  test.skip('c', () => {});\n\
                   it.each([1, 2])('d %s', (n) => {});\n  test.todo('later');\n  helper('e', () => {});\n});\n\
                   test(`f`, () => {});\n";
        for lang in [Lang::TypeScript, Lang::JavaScript, Lang::Tsx] {
            assert_eq!(
                names(lang, src),
                ["a", "b", "c", "d %s", "f"],
                "{}",
                lang.name()
            );
        }
    }
}
