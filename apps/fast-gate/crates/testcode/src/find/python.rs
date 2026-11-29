//! Python, as pytest collects by default: a function whose name starts with `test` at the top of
//! the file, and such a method in a class whose name starts with `Test`, nested classes included.

use super::{Test, children, text};
use tree_sitter::Node;

pub fn find<'t>(root: Node<'t>, src: &[u8]) -> Vec<Test<'t>> {
    let mut tests = Vec::new();
    scope(root, src, &mut tests);
    tests
}

/// The tests directly in a module or a test class's body.
fn scope<'t>(block: Node<'t>, src: &[u8], tests: &mut Vec<Test<'t>>) {
    for child in children(block) {
        let (head, def) = match child.kind() {
            "decorated_definition" => match child.child_by_field_name("definition") {
                Some(d) => (child, d),
                None => continue,
            },
            _ => (child, child),
        };
        let name = def.child_by_field_name("name").map_or("", |n| text(n, src));
        match def.kind() {
            "function_definition" if name.starts_with("test") => {
                if let Some(body) = def.child_by_field_name("body") {
                    tests.push(Test {
                        name: name.to_owned(),
                        node: def,
                        body,
                        head_row: head.start_position().row,
                    });
                }
            }
            "class_definition" if name.starts_with("Test") => {
                if let Some(body) = def.child_by_field_name("body") {
                    scope(body, src, tests);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::find::names;
    use crate::lang::Lang;

    #[test]
    fn a_test_is_a_test_function_or_a_test_method_of_a_test_class() {
        let src = "import pytest\n\ndef test_a():\n    pass\n\n@pytest.mark.slow\nasync def test_b():\n    pass\n\n\
                   def helper():\n    def test_inner():\n        pass\n\nclass TestC:\n    def test_d(self):\n        pass\n\
                   \n    def setup_method(self):\n        pass\n\n    class TestE:\n        def test_f(self):\n            pass\n\n\
                   class Other:\n    def test_g(self):\n        pass\n";
        assert_eq!(
            names(Lang::Python, src),
            ["test_a", "test_b", "test_d", "test_f"]
        );
    }
}
