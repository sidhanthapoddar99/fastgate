use super::{chain, reached, tree};
use crate::imports::python::scan;

#[test]
fn conftests_above_a_test_belong_to_it() {
    let files = [
        ("conftest.py", ""),
        ("tests/conftest.py", "import helper"),
        ("tests/unit/conftest.py", ""),
        ("tests/other/conftest.py", ""),
        ("helper.py", ""),
        ("tests/unit/test_a.py", ""),
    ];
    let found = scan(&tree(&files).sources());
    let expected = [
        "conftest.py",
        "helper.py",
        "tests/conftest.py",
        "tests/unit/conftest.py",
    ];
    assert_eq!(reached(&found, "tests/unit/test_a.py"), expected);
    let way = [
        "tests/unit/test_a.py:0 runs under tests/conftest.py",
        "tests/conftest.py:1 imports helper.py",
    ];
    assert_eq!(chain(&found, "tests/unit/test_a.py", "helper.py"), way);
}

#[test]
fn a_linked_test_folder_has_the_conftests_of_both_places() {
    let mut tree = tree(&[
        ("core/conftest.py", ""),
        ("core/tests/conftest.py", ""),
        (
            "core/tests/test_a.py",
            "from ..helper import x\nfrom .near import y",
        ),
        ("core/tests/near.py", ""),
        ("tests/conftest.py", ""),
        ("tests/helper.py", ""),
    ]);
    tree.links.push(("tests/core", "core/tests"));
    let found = scan(&tree.sources());
    let expected = [
        "core/conftest.py",
        "core/tests/conftest.py",
        "core/tests/near.py",
        "tests/conftest.py",
        "tests/helper.py",
    ];
    assert_eq!(reached(&found, "core/tests/test_a.py"), expected);
}

#[test]
fn a_module_named_only_in_a_folder_that_a_conftest_names_is_reached() {
    let files = [
        ("docs/ext/pages.py", ""),
        ("docs/ext/__init__.py", ""),
        ("docs/__init__.py", ""),
        ("docs/unused.py", ""),
        (
            "tests/conftest.py",
            "ROOTS = Path(__file__).parent / 'roots'",
        ),
        (
            "tests/roots/test-pages/conf.py",
            "extensions = ['docs.ext.pages']",
        ),
        (
            "tests/test_a.py",
            "@pytest.mark.sphinx('html', testroot='pages')\ndef test(): ...",
        ),
    ];
    let found = scan(&tree(&files).sources());
    let expected = [
        "docs/__init__.py",
        "docs/ext/__init__.py",
        "docs/ext/pages.py",
        "tests/conftest.py",
        "tests/roots/test-pages/conf.py",
    ];
    assert_eq!(reached(&found, "tests/test_a.py"), expected);
}

#[test]
fn installed_commands_and_plugins_lead_to_their_modules() {
    let files = [
        (
            "pyproject.toml",
            "[project.scripts]\ntool = \"app.cli:main\"\n[project.entry-points.pytest11]\nmine = \"app.plugin\"\n\
             [tool.pytest.ini_options]\naddopts = \"-p app.early\"",
        ),
        ("app/cli.py", ""),
        ("app/plugin.py", ""),
        ("app/early.py", ""),
        ("app/unused.py", ""),
        ("tests/test_a.py", "run(['tool', 'build'])"),
        ("tests/test_b.py", ""),
    ];
    let found = scan(&tree(&files).sources());
    assert_eq!(
        reached(&found, "tests/test_a.py"),
        ["app/cli.py", "app/early.py", "app/plugin.py"]
    );
    assert_eq!(
        reached(&found, "tests/test_b.py"),
        ["app/early.py", "app/plugin.py"]
    );
}
