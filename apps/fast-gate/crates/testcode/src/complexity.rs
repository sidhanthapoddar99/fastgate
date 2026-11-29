//! Branches and loops in a test: cyclomatic complexity, one plus each decision, and cognitive
//! complexity, which adds the nesting depth to each structure, after SonarSource's definition.
//! Loops and branches in a test usually mean several cases in one.

use crate::find::children;
use crate::lang::Lang;
use tree_sitter::Node;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Complexity {
    pub cyclomatic: u32,
    pub cognitive: u32,
}

/// What one node is to the two counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// `if`; an `if` in an `else` is an else-if.
    If,
    /// An `else` or `elif` clause.
    Else,
    Loop,
    Switch,
    /// One case of a switch or match, not the default one.
    Case,
    Catch,
    Ternary,
    /// A logical operator: `&&`, `||`, `??`, `and`, `or`.
    Logic,
    /// A closure or a nested function: deeper nesting, no count of its own.
    Nest,
    /// A comprehension's `for` or `if`, a decision with no nesting.
    Clause,
    Other,
}

impl Complexity {
    /// The complexity of a test's body.
    pub fn of(body: Node<'_>, lang: Lang, src: &[u8]) -> Self {
        let mut c = Self {
            cyclomatic: 1,
            cognitive: 0,
        };
        walk(body, lang, src, 0, &mut c);
        c
    }
}

fn walk(node: Node<'_>, lang: Lang, src: &[u8], nesting: u32, c: &mut Complexity) {
    let shape = shape(node, lang, src);
    let mut inner = nesting;
    match shape {
        Shape::If | Shape::Loop | Shape::Switch | Shape::Catch | Shape::Ternary => {
            let else_if = shape == Shape::If && is_else(node.parent(), lang);
            c.cyclomatic += u32::from(shape != Shape::Switch);
            c.cognitive += if else_if { 1 } else { 1 + nesting };
            inner = nesting + 1;
        }
        Shape::Else => {
            let holds_if = node.named_child(0).is_some_and(|n| shape_of_if(n, lang));
            c.cognitive += u32::from(!holds_if);
            if lang == Lang::Python {
                c.cyclomatic += u32::from(node.kind() == "elif_clause");
            }
            inner = if holds_if { nesting } else { nesting + 1 };
        }
        Shape::Case | Shape::Clause => c.cyclomatic += 1,
        Shape::Logic => {
            c.cyclomatic += 1;
            c.cognitive += u32::from(!continues_sequence(node, src));
        }
        Shape::Nest => inner = nesting + 1,
        Shape::Other => {}
    }
    for child in children(node) {
        // An if's else clause sits at the if's own depth.
        let depth = if shape == Shape::If && shape_of(child, lang, src) == Shape::Else {
            nesting
        } else {
            inner
        };
        walk(child, lang, src, depth, c);
    }
}

fn shape_of_if(node: Node<'_>, lang: Lang) -> bool {
    matches!(
        (lang, node.kind()),
        (Lang::Rust, "if_expression") | (_, "if_statement")
    )
}

fn is_else(parent: Option<Node<'_>>, lang: Lang) -> bool {
    parent.is_some_and(|p| p.kind() == "else_clause" && lang != Lang::Python)
}

fn shape_of(node: Node<'_>, lang: Lang, src: &[u8]) -> Shape {
    shape(node, lang, src)
}

fn shape(node: Node<'_>, lang: Lang, src: &[u8]) -> Shape {
    match lang {
        Lang::Rust => rust(node, src),
        Lang::Python => python(node, src),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => js(node, src),
    }
}

fn operator<'s>(node: Node<'_>, src: &'s [u8]) -> &'s str {
    node.child_by_field_name("operator")
        .map_or("", |o| crate::find::text(o, src))
}

fn rust(node: Node<'_>, src: &[u8]) -> Shape {
    match node.kind() {
        "if_expression" => Shape::If,
        "else_clause" => Shape::Else,
        "for_expression" | "while_expression" | "loop_expression" => Shape::Loop,
        "match_expression" => Shape::Switch,
        "match_arm" => {
            let pattern = node.child_by_field_name("pattern");
            if pattern.is_some_and(|p| crate::find::text(p, src).trim() == "_") {
                Shape::Other
            } else {
                Shape::Case
            }
        }
        "binary_expression" if matches!(operator(node, src), "&&" | "||") => Shape::Logic,
        "closure_expression" | "function_item" => Shape::Nest,
        _ => Shape::Other,
    }
}

fn python(node: Node<'_>, src: &[u8]) -> Shape {
    match node.kind() {
        "if_statement" => Shape::If,
        "elif_clause" => Shape::Else,
        "else_clause" if node.parent().is_some_and(|p| p.kind() == "if_statement") => Shape::Else,
        "for_statement" | "while_statement" => Shape::Loop,
        "match_statement" => Shape::Switch,
        "case_clause" => {
            let pattern = node.named_child(0);
            if pattern.is_some_and(|p| crate::find::text(p, src).trim() == "_") {
                Shape::Other
            } else {
                Shape::Case
            }
        }
        "except_clause" => Shape::Catch,
        "conditional_expression" => Shape::Ternary,
        "boolean_operator" => Shape::Logic,
        "for_in_clause" | "if_clause" => Shape::Clause,
        "lambda" | "function_definition" => Shape::Nest,
        _ => Shape::Other,
    }
}

fn js(node: Node<'_>, src: &[u8]) -> Shape {
    match node.kind() {
        "if_statement" => Shape::If,
        "else_clause" => Shape::Else,
        "for_statement" | "for_in_statement" | "while_statement" | "do_statement" => Shape::Loop,
        "switch_statement" => Shape::Switch,
        "switch_case" => Shape::Case,
        "catch_clause" => Shape::Catch,
        "ternary_expression" => Shape::Ternary,
        "binary_expression" if matches!(operator(node, src), "&&" | "||" | "??") => Shape::Logic,
        "arrow_function" | "function_expression" | "function_declaration" => Shape::Nest,
        _ => Shape::Other,
    }
}

/// Whether a logical operator continues its parent's run of the same operator, so `a && b && c`
/// counts once for cognitive complexity.
fn continues_sequence(node: Node<'_>, src: &[u8]) -> bool {
    node.parent()
        .is_some_and(|p| p.kind() == node.kind() && operator(p, src) == operator(node, src))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::find::find;

    fn of(lang: Lang, src: &str) -> Complexity {
        let tree = lang.parse(src).expect("a tree");
        let (tests, _) = find(lang, &tree, src.as_bytes());
        Complexity::of(tests[0].body, lang, src.as_bytes())
    }

    #[test]
    fn a_straight_test_is_one_and_zero() {
        let c = of(
            Lang::Rust,
            "#[test]\nfn a() { let x = 1; assert_eq!(x, 1); }\n",
        );
        assert_eq!(
            c,
            Complexity {
                cyclomatic: 1,
                cognitive: 0
            }
        );
    }

    #[test]
    fn each_language_counts_the_same_shape_alike() {
        // if (+1), && (+1), || (+1) / else-if (+1) / else / for (+1), nested if (+1)
        // cognitive: if 1, && 1, || 1, else-if 1, else 1, for 1, nested if 2 = 8
        let rust = "#[test]\nfn a() {\n if a && b || c { } else if d { } else { }\n for i in x { if i { } }\n}\n";
        let py = "def test_a():\n    if a and b or c:\n        pass\n    elif d:\n        pass\n    else:\n        pass\n    for i in x:\n        if i:\n            pass\n";
        let ts = "test('a', () => {\n if (a && b || c) { } else if (d) { } else { }\n for (const i of x) { if (i) { } }\n});\n";
        for (lang, src) in [
            (Lang::Rust, rust),
            (Lang::Python, py),
            (Lang::TypeScript, ts),
        ] {
            assert_eq!(
                of(lang, src),
                Complexity {
                    cyclomatic: 7,
                    cognitive: 8
                },
                "{}",
                lang.name()
            );
        }
    }

    #[test]
    fn a_closure_deepens_nesting_and_a_default_case_is_free() {
        let ts = "test('a', () => {\n xs.forEach((x) => { if (x) { } });\n switch (y) { case 1: break; default: }\n});\n";
        // if inside a closure: 1 + 1; switch 1; case +1 cyclomatic
        assert_eq!(
            of(Lang::TypeScript, ts),
            Complexity {
                cyclomatic: 3,
                cognitive: 3
            }
        );
    }
}
