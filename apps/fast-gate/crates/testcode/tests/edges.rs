//! The shapes a finder must neither miss nor invent: arithmetic in a data literal, tests
//! registered by name, fixtures, describe chains, nested and conditional test code, and the
//! comments and calls that must not hide a wait or an environment change.

use fast_gate_testcode::{Checked, Lang, Policy, check_file};

fn checked(path: &str, src: &str) -> Checked {
    let lang = Lang::of(path).expect("a language");
    check_file(path, lang, src, &Policy::default()).expect("parsed")
}

fn rules(c: &Checked) -> Vec<&str> {
    c.findings
        .iter()
        .filter_map(|f| f.rule.as_deref())
        .collect()
}

fn names(c: &Checked) -> Vec<&str> {
    c.tests.iter().map(|t| t.name.as_str()).collect()
}

fn rust_test_with_rows(row: &str) -> String {
    let rows = ["1,", "2,", row, "4,", "5,"]
        .map(|r| format!("        {r}\n"))
        .concat();
    format!("#[test]\nfn rows() {{\n    let v = vec![\n{rows}    ];\n    go(v);\n}}\n")
}

#[test]
fn arithmetic_in_a_macro_literal_is_a_step_and_a_negative_number_is_data() {
    let steps = |row: &str| {
        checked("tests/rows.rs", &rust_test_with_rows(row)).tests[0]
            .lines
            .steps
    };
    assert!(
        steps("2 + 3,") > steps("23,"),
        "an operator makes the row a step"
    );
    assert_eq!(
        steps("-3,"),
        steps("3,"),
        "a negative literal is still data"
    );
}

#[test]
fn a_test_registered_by_name_still_counts_its_file() {
    let body: String = (0..600).map(|i| format!("  const a{i} = {i};\n")).collect();
    let src = format!("function roundTrip() {{\n{body}}}\ntest('round trip', roundTrip);\n");
    let c = checked("src/codec.test.ts", &src);
    assert!(rules(&c).contains(&"test-file-length"), "{:?}", rules(&c));
}

#[test]
fn a_pytest_fixture_is_not_a_test_whatever_its_name() {
    let src = "import pytest\n\n@pytest.fixture\ndef test_data():\n    return 1\n\ndef test_real():\n    pass\n";
    assert_eq!(names(&checked("tests/test_x.py", src)), ["test_real"]);
}

#[test]
fn a_describe_chain_is_a_group_and_a_hook_is_not_a_test() {
    let src = "test.describe('group', () => {\n  test.beforeEach(() => {});\n  test('a', () => { go(); });\n  it.skip('b', () => {});\n  describe.each([1])('c', () => { test('d', () => {}); });\n});\n";
    assert_eq!(names(&checked("e2e/a.spec.ts", src)), ["a", "b", "d"]);
}

#[test]
fn rust_test_code_under_a_compound_cfg_is_test_code() {
    let src = "#[cfg(all(test, feature = \"x\"))]\nmod t {\n    fn helper() { std::thread::sleep(std::time::Duration::from_millis(50)); }\n}\n";
    assert_eq!(checked("src/lib.rs", src).waits.len(), 1);
}

#[test]
fn python_tests_under_a_top_level_if_or_try_are_found() {
    let src = "import sys\nif sys.version_info >= (3, 11):\n    def test_new():\n        pass\ntry:\n    import x\nexcept ImportError:\n    pass\nelse:\n    def test_x():\n        pass\n";
    assert_eq!(
        names(&checked("tests/test_v.py", src)),
        ["test_new", "test_x"]
    );
}

#[test]
fn a_nested_test_module_is_scanned_once() {
    let src = "#[cfg(test)]\nmod tests {\n    #[cfg(test)]\n    mod inner {\n        #[test]\n        fn a() { std::thread::sleep(std::time::Duration::from_millis(5)); }\n    }\n}\n";
    let c = checked("src/lib.rs", src);
    assert_eq!(c.waits.len(), 1);
    assert_eq!(rules(&c).iter().filter(|r| **r == "test-sleep").count(), 1);
}

#[test]
fn an_allow_above_a_python_statement_allows_that_statement_only() {
    let src = "import time\n\ndef test_x():\n    # fast-gate: allow test-sleep -- the server needs a moment\n    time.sleep(1)\n    time.sleep(2)\n";
    let c = checked("tests/test_x.py", src);
    let lines: Vec<Option<u32>> = c
        .findings
        .iter()
        .filter(|f| f.rule.as_deref() == Some("test-sleep"))
        .map(|f| f.line)
        .collect();
    assert_eq!(lines, [Some(6)]);
}

#[test]
fn a_comment_naming_a_fake_clock_fakes_nothing() {
    let src = "// We never call useFakeTimers( here.\ntest('waits', async () => {\n  await new Promise((r) => setTimeout(r, 500));\n});\n";
    assert!(rules(&checked("src/a.test.ts", src)).contains(&"test-sleep"));
}

#[test]
fn clearing_another_timer_does_not_excuse_a_kept_sleep() {
    let src = "test('waits', async () => {\n  const pause = Bun.sleep(5000);\n  clearTimeout(timer);\n  await pause;\n});\n";
    assert!(rules(&checked("src/a.test.ts", src)).contains(&"test-sleep"));
}

#[test]
fn a_lowercase_literal_key_restores_only_itself() {
    let src = "import os\n\ndef test_x(value):\n    os.environ[\"TOKEN\"] = \"x\"\n    os.environ[\"debug\"] = value\n";
    let c = checked("tests/test_x.py", src);
    assert!(
        c.shares.iter().any(|s| s.what.contains("TOKEN")),
        "{:?}",
        c.shares
    );
}

#[test]
fn a_patch_of_another_dict_does_not_scope_the_environment() {
    let src = "import os\nfrom unittest import mock\n\ndef test_x():\n    with mock.patch.dict(settings, {\"a\": 1}):\n        os.environ[\"TOKEN\"] = \"x\"\n";
    let c = checked("tests/test_x.py", src);
    assert!(
        c.shares.iter().any(|s| s.what.contains("TOKEN")),
        "{:?}",
        c.shares
    );
}

#[test]
fn the_word_yield_in_a_comment_is_no_teardown() {
    let src = "import os\nimport pytest\n\n@pytest.fixture\ndef token():\n    os.environ[\"TOKEN\"] = \"x\"\n    # no yield here: the value stays\n    os.environ[\"TOKEN\"] = \"y\"\n";
    let c = checked("tests/test_x.py", src);
    assert!(
        c.shares.iter().any(|s| s.what.contains("TOKEN")),
        "{:?}",
        c.shares
    );
}

#[test]
fn a_fixed_port_finding_names_the_call_not_its_arguments() {
    let src = "def test_x():\n    make_client(token=\"hunter2\").connect((\"127.0.0.1\", 8421))\n";
    let c = checked("tests/test_x.py", src);
    assert!(rules(&c).contains(&"test-fixed-port"), "{:?}", rules(&c));
    for f in &c.findings {
        assert!(!f.message.contains("hunter2"), "{}", f.message);
    }
}
