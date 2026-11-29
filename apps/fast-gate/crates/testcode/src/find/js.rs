//! TypeScript and JavaScript, as bun and vitest run them: a call of `test` or `it`, or of a
//! chain on them such as `test.skip`, `it.only` or `test.each(table)`, that is given a function.
//! The test is the call; its body is the function's.

use super::{Test, children, text};
use tree_sitter::Node;

const TEST_CALLS: [&str; 2] = ["test", "it"];

pub fn find<'t>(root: Node<'t>, src: &[u8]) -> Vec<Test<'t>> {
    let mut tests = Vec::new();
    walk(root, src, &mut tests);
    tests
}

fn walk<'t>(node: Node<'t>, src: &[u8], tests: &mut Vec<Test<'t>>) {
    if node.kind() == "call_expression"
        && let Some(test) = test_call(node, src)
    {
        tests.push(test);
        return;
    }
    for child in children(node) {
        walk(child, src, tests);
    }
}

fn test_call<'t>(call: Node<'t>, src: &[u8]) -> Option<Test<'t>> {
    let callee = call.child_by_field_name("function")?;
    if !TEST_CALLS.contains(&root_name(callee, src)) {
        return None;
    }
    let args = call.child_by_field_name("arguments")?;
    let args = children(args);
    let function = args.iter().rev().find(|a| {
        matches!(
            a.kind(),
            "arrow_function" | "function_expression" | "function"
        )
    })?;
    let name = args
        .iter()
        .find(|a| matches!(a.kind(), "string" | "template_string"))
        .map_or_else(String::new, |s| unquote(text(*s, src)));
    Some(Test {
        name,
        node: call,
        body: function.child_by_field_name("body")?,
        head_row: call.start_position().row,
    })
}

/// The name a callee chain starts from: `test` for `test.each([..])` or `test.skip`.
fn root_name<'s>(node: Node<'_>, src: &'s [u8]) -> &'s str {
    match node.kind() {
        "identifier" => text(node, src),
        "member_expression" => node
            .child_by_field_name("object")
            .map_or("", |o| root_name(o, src)),
        "call_expression" => node
            .child_by_field_name("function")
            .map_or("", |f| root_name(f, src)),
        _ => "",
    }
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
