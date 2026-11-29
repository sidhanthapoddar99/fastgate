//! Rust: a function with a test attribute (`#[test]`, or any attribute whose path ends in `test`,
//! such as `#[tokio::test]` and `#[sqlx::test]`, or `#[rstest]` and `#[test_case(..)]`), in any
//! module; and each module marked `#[cfg(test)]`.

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
                if attributes.iter().any(|a| is_test_attribute(*a, src))
                    && let Some(body) = child.child_by_field_name("body")
                {
                    tests.push(Test {
                        name: name(child, src),
                        node: child,
                        body,
                        head_row: head(&attributes, child),
                    });
                }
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
    whole == "#[cfg(test)]"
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
}
