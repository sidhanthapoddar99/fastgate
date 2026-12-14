//! Cases that the project's skip list leaves out of a suite.

use super::*;

const TESTS: &str = "import pytest\n\
    @pytest.mark.parametrize('n', [1, 11])\n\
    def test_data(n):\n    assert n != 1\n\
    class TestPay:\n    def test_refund(self):\n        assert False\n\
    def test_refund():\n    pass\n";

fn skip(case: &str) -> String {
    format!("[[skip]]\ncase = '{case}'\nreason = 'r'\nuntil = 2999-01-01\n")
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn the_list_leaves_out_exact_cases_in_one_process_and_in_groups() {
    let other = "def test_other():\n    assert False\n";
    let pass = "def test_pass():\n    pass\n";
    for groups in [false, true] {
        let mut files = vec![("test_a.py", TESTS)];
        if groups {
            files.extend([
                ("test_b.py", other),
                ("test_c.py", pass),
                ("test_d.py", pass),
            ]);
        }
        let suite = Suite::new(&files);
        assert_eq!(suite.run(&["--no-cache"]).exit, 1);
        let mut list = skip("test_a.py test_data[1]") + &skip("test_a.py TestPay::test_refund");
        let mut skipped = 2;
        if groups {
            // Nothing of the file is left to run.
            list += &skip("test_b.py test_other");
            skipped += 1;
        }
        suite.write(".fastgate/skip.toml", &list);
        let ran = suite.run(&["--cache"]);
        assert_eq!(ran.exit, 0, "{:#}", ran.doc);
        assert_eq!(ran.doc["cases"]["skipped"], skipped, "{:#}", ran.doc);
        assert_eq!(
            ran.doc["cases"]["passed"],
            files.len() + 1 - usize::from(groups)
        );
        let entries = ran.doc["targets"][0]["skip_list"].as_array();
        assert_eq!(entries.map(Vec::len), Some(skipped), "{:#}", ran.doc);
        let reused = suite.run(&["--cache"]);
        assert!(
            !reused.doc["targets"][0]["reused"].is_null(),
            "{:#}",
            reused.doc
        );
        let named = suite.run(&["--case", "test_a.py test_data[1]"]);
        assert_eq!(named.exit, 1, "{:#}", named.doc);
    }
}

#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_suite_with_every_case_left_out_is_no_pass_and_xdist_refuses() {
    let suite = Suite::new(&[("test_a.py", "def test_one():\n    pass\n")]);
    suite.write(".fastgate/skip.toml", &skip("test_a.py test_one"));
    let ran = suite.run(&[]);
    assert_ne!(ran.exit, 0, "{:#}", ran.doc);
    assert_eq!(ran.doc["cases"]["skipped"], 1, "{:#}", ran.doc);

    let suite = Suite::with("args = ['-n', '2']", &[("test_a.py", TESTS)]);
    suite.write(".fastgate/skip.toml", &skip("test_a.py test_refund"));
    let ran = suite.run(&[]);
    assert_eq!(ran.exit, 3, "{:#}", ran.doc);
    let said = ran.doc.to_string();
    assert!(
        said.contains("leave out cases under pytest-xdist"),
        "{said}"
    );
}
