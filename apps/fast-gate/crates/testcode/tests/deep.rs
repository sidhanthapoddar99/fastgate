//! A tree too deep to walk by recursion is reported, never a crash. Its own test binary, so a
//! stack overflow cannot take the other tests with it.

use fast_gate_testcode::{Lang, Policy, check_file};

#[test]
fn a_very_deep_expression_is_an_error_not_a_crash() {
    let depth = 100_000;
    let src = format!(
        "def test_deep():\n    x = {}1{}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    let r = check_file("tests/test_deep.py", Lang::Python, &src, &Policy::default());
    assert!(
        r.is_err(),
        "a tree past the depth limit cannot be measured whole"
    );
}
