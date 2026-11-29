//! Proven constant data: a literal whose every value is itself a literal, so reading it runs
//! nothing. A call, a variable, an operator other than a minus sign on a number, or a string that
//! interpolates makes it code.

use crate::find::{children, text};
use crate::lang::Lang;
use tree_sitter::Node;

/// Whether `node` is constant data in `lang`.
pub fn is_constant(node: Node<'_>, lang: Lang, src: &[u8]) -> bool {
    match lang {
        Lang::Rust => rust(node, src),
        Lang::Python => python(node, src),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => js(node, src),
    }
}

/// The named children that are not comments.
fn values(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    children(node)
        .into_iter()
        .filter(|c| c.is_named() && !crate::measure::is_comment(*c))
}

fn all(node: Node<'_>, f: impl Fn(Node<'_>) -> bool) -> bool {
    values(node).all(f)
}

/// A minus sign on a number literal.
fn negative(node: Node<'_>, src: &[u8], number: &[&str]) -> bool {
    let operand = values(node).next();
    text(node, src).trim_start().starts_with('-')
        && operand.is_some_and(|o| number.contains(&o.kind()))
}

const RUST_NUMBERS: [&str; 2] = ["integer_literal", "float_literal"];

fn rust(node: Node<'_>, src: &[u8]) -> bool {
    match node.kind() {
        "integer_literal" | "float_literal" | "string_literal" | "raw_string_literal"
        | "char_literal" | "boolean_literal" | "negative_literal" => true,
        "unary_expression" => negative(node, src, &RUST_NUMBERS),
        "array_expression" | "tuple_expression" => all(node, |c| rust(c, src)),
        // `Case { input: "a", want: 1 }`: the field names are names, the values must be constant.
        "struct_expression" => node.child_by_field_name("body").is_some_and(|b| {
            all(b, |f| {
                f.kind() == "field_initializer"
                    && f.child_by_field_name("value").is_some_and(|v| rust(v, src))
            })
        }),
        // `vec![..]`: its tokens are not parsed as expressions, so only literals and punctuation
        // prove it constant; any name may be a call or a variable.
        "macro_invocation" => {
            let is_vec = node
                .child_by_field_name("macro")
                .is_some_and(|m| text(m, src) == "vec");
            is_vec
                && values(node)
                    .filter(|c| c.kind() == "token_tree")
                    .all(|t| token_tree(t))
        }
        _ => false,
    }
}

/// A macro's tokens: literals and the brackets and commas between them, and a minus sign right
/// before a number. Any other token, such as an operator or a name, may compute something.
fn token_tree(node: Node<'_>) -> bool {
    let tokens: Vec<Node<'_>> = children(node)
        .into_iter()
        .filter(|c| !crate::measure::is_comment(*c))
        .collect();
    tokens.iter().enumerate().all(|(i, c)| match c.kind() {
        "token_tree" => token_tree(*c),
        "-" => tokens
            .get(i + 1)
            .is_some_and(|n| RUST_NUMBERS.contains(&n.kind())),
        "," | ";" | "(" | ")" | "[" | "]" | "{" | "}" => true,
        k => {
            RUST_NUMBERS.contains(&k)
                || matches!(
                    k,
                    "string_literal" | "raw_string_literal" | "char_literal" | "boolean_literal"
                )
        }
    })
}

fn python(node: Node<'_>, src: &[u8]) -> bool {
    match node.kind() {
        "integer" | "float" | "true" | "false" | "none" => true,
        "string" => !values(node).any(|c| c.kind() == "interpolation"),
        "concatenated_string" => all(node, |c| python(c, src)),
        "unary_operator" => negative(node, src, &["integer", "float"]),
        "list" | "tuple" | "set" => all(node, |c| python(c, src)),
        "dictionary" => all(node, |p| {
            p.kind() == "pair"
                && p.child_by_field_name("key").is_some_and(|k| python(k, src))
                && p.child_by_field_name("value")
                    .is_some_and(|v| python(v, src))
        }),
        _ => false,
    }
}

fn js(node: Node<'_>, src: &[u8]) -> bool {
    match node.kind() {
        "number" | "true" | "false" | "null" | "undefined" | "string" => true,
        "template_string" => !values(node).any(|c| c.kind() == "template_substitution"),
        "unary_expression" => negative(node, src, &["number"]),
        "array" => all(node, |c| js(c, src)),
        "object" => all(node, |p| {
            p.kind() == "pair"
                && p.child_by_field_name("key").is_some_and(|k| {
                    matches!(k.kind(), "property_identifier" | "string" | "number")
                })
                && p.child_by_field_name("value").is_some_and(|v| js(v, src))
        }),
        // `[..] as const` and `satisfies T`: a type runs nothing.
        "as_expression" | "satisfies_expression" => values(node).next().is_some_and(|e| js(e, src)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the value of the first `let`, assignment or `const` in `src` is constant.
    fn value(lang: Lang, src: &str) -> bool {
        let tree = lang.parse(src).expect("a tree");
        fn find<'t>(n: Node<'t>) -> Option<Node<'t>> {
            if let Some(v) = n
                .child_by_field_name("value")
                .or_else(|| n.child_by_field_name("right"))
            {
                return Some(v);
            }
            children(n).into_iter().find_map(find)
        }
        let v = find(tree.root_node()).expect("a value");
        is_constant(v, lang, src.as_bytes())
    }

    #[test]
    fn literals_of_literals_are_constant_and_anything_that_runs_is_not() {
        let cases: &[(Lang, &str, bool)] = &[
            (Lang::Rust, "let a = [(1, \"x\"), (-2, \"y\")];", true),
            (Lang::Rust, "let a = vec![(1, 'a'), (2, 'b')];", true),
            (Lang::Rust, "let a = vec![f(1), 2];", false),
            (Lang::Rust, "let a = [x, 2];", false),
            (Lang::Rust, "let a = Case { input: \"a\", want: 1 };", true),
            (
                Lang::Rust,
                "let a = Case { input: make(), want: 1 };",
                false,
            ),
            (Lang::Rust, "let a = [1 + 2];", false),
            (
                Lang::Python,
                "a = {\"k\": [1, -2.5, None], \"j\": (True, 'x')}",
                true,
            ),
            (Lang::Python, "a = [f(1)]", false),
            (Lang::Python, "a = [f\"{x}\"]", false),
            (Lang::Python, "a = [i for i in y]", false),
            (Lang::Python, "a = {k: 1}", false),
            (
                Lang::TypeScript,
                "const a = [{ id: 1, name: 'x', on: true }, { id: -2, name: `y`, on: null }];",
                true,
            ),
            (Lang::TypeScript, "const a = [1, 2] as const;", true),
            (Lang::TypeScript, "const a = [{ id: make() }];", false),
            (Lang::TypeScript, "const a = [`x${y}`];", false),
            (Lang::TypeScript, "const a = [{ ...base }];", false),
            (Lang::TypeScript, "const a = [{ id }];", false),
            (Lang::TypeScript, "const a = [{ [k]: 1 }];", false),
        ];
        for (lang, src, want) in cases {
            assert_eq!(value(*lang, src), *want, "{}: {src}", lang.name());
        }
    }
}
