//! Rust: a function with a test attribute (`#[test]`, or any attribute whose path ends in `test`,
//! such as `#[tokio::test]` and `#[sqlx::test]`, or `#[rstest]` and `#[test_case(..)]`), in any
//! module; and each module compiled only for tests: `#[cfg(test)]`, or an `all(..)` that holds
//! `test`, such as `#[cfg(all(test, feature = "x"))]`.

use super::{Test, TestModule, children, text};
use tree_sitter::Node;

pub fn find<'t>(root: Node<'t>, src: &[u8]) -> (Vec<Test<'t>>, Vec<TestModule<'t>>) {
    let mut tests = Vec::new();
    let mut modules = Vec::new();
    walk(root, src, &mut tests, &mut modules);
    (tests, modules)
}

fn walk<'t>(
    node: Node<'t>,
    src: &[u8],
    tests: &mut Vec<Test<'t>>,
    modules: &mut Vec<TestModule<'t>>,
) {
    let mut attributes: Vec<Node<'t>> = Vec::new();
    for child in children(node) {
        match child.kind() {
            "attribute_item" => attributes.push(child),
            "line_comment" | "block_comment" => {}
            "function_item" => {
                tests.extend(test_fn(child, &attributes, src));
                attributes.clear();
            }
            "mod_item" => {
                if attributes.iter().any(|a| is_cfg_test(*a, src)) {
                    modules.push(TestModule {
                        name: name(child, src),
                        node: child,
                        head_row: head(&attributes, child),
                    });
                }
                attributes.clear();
                walk(child, src, tests, modules);
            }
            _ => {
                attributes.clear();
                walk(child, src, tests, modules);
            }
        }
    }
}

/// The function as a test, when one of its attributes marks it as one.
fn test_fn<'t>(f: Node<'t>, attributes: &[Node<'t>], src: &[u8]) -> Option<Test<'t>> {
    if !attributes.iter().any(|a| is_test_attribute(*a, src)) {
        return None;
    }
    Some(Test {
        name: name(f, src),
        node: f,
        body: f.child_by_field_name("body")?,
        head_row: head(attributes, f),
    })
}

fn name(node: Node<'_>, src: &[u8]) -> String {
    node.child_by_field_name("name")
        .map_or_else(String::new, |n| text(n, src).to_owned())
}

fn head(attributes: &[Node<'_>], item: Node<'_>) -> usize {
    attributes
        .first()
        .map_or(item.start_position().row, |a| a.start_position().row)
}

/// The attribute's path, such as `tokio::test`, without its arguments.
fn path<'s>(item: Node<'_>, src: &'s [u8]) -> &'s str {
    let attribute = children(item).into_iter().find(|c| c.kind() == "attribute");
    attribute
        .and_then(|a| a.named_child(0))
        .map_or("", |p| text(p, src))
}

fn is_test_attribute(item: Node<'_>, src: &[u8]) -> bool {
    let path = path(item, src);
    let last = path.rsplit("::").next().unwrap_or(path);
    last == "test" || last == "rstest" || last == "test_case"
}

fn is_cfg_test(item: Node<'_>, src: &[u8]) -> bool {
    let whole: String = text(item, src)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    whole
        .strip_prefix("#[cfg(")
        .and_then(|r| r.strip_suffix(")]"))
        .is_some_and(test_only)
}

/// Whether a `cfg` predicate holds only when compiling tests: `test`, or `all(..)` with such a part.
fn test_only(predicate: &str) -> bool {
    if predicate == "test" {
        return true;
    }
    let Some(inner) = predicate
        .strip_prefix("all(")
        .and_then(|r| r.strip_suffix(')'))
    else {
        return false;
    };
    let mut depth = 0usize;
    let mut start = 0;
    let mut parts = Vec::new();
    for (i, c) in inner.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&inner[start..]);
    parts.into_iter().any(test_only)
}

#[cfg(test)]
mod tests {
    use crate::find::names;
    use crate::lang::Lang;

    #[test]
    fn a_test_is_a_function_with_a_test_attribute_in_any_module() {
        let src = "#[test]\nfn plain() {}\n#[tokio::test]\nasync fn tokio() {}\n\
                   #[cfg(test)]\nmod t {\n    #[sqlx::test]\n    // a comment between\n    #[ignore]\n    async fn db() {}\n\
                   #[rstest]\n    fn cases() {}\n    fn helper() {}\n    #[derive(Debug)]\n    struct S;\n}\n\
                   #[test_case(1)]\nfn one(x: u8) {}\n#[testing]\nfn not_a_test() {}\n";
        assert_eq!(
            names(Lang::Rust, src),
            ["plain", "tokio", "db", "cases", "one"]
        );
    }

    #[test]
    fn only_a_cfg_that_needs_test_marks_a_test_module() {
        for (cfg, is) in [
            ("test", true),
            ("all(test, feature = \"x\")", true),
            ("all(unix, all(test))", true),
            ("any(test, unix)", false),
            ("not(test)", false),
        ] {
            assert_eq!(super::test_only(&cfg.replace(' ', "")), is, "{cfg}");
        }
    }
}
