use super::{chain, reached, tree, wide};
use crate::imports::python::scan;

/// What `tests/test_a.py` with this text reaches in a project of a few modules.
#[track_caller]
fn reaches(text: &str, expected: &[&str]) {
    let files = [
        ("app/__init__.py", ""),
        ("app/one.py", ""),
        ("app/two.py", ""),
        ("app/deep/__init__.py", ""),
        ("app/deep/three.py", ""),
        ("other.py", ""),
        ("tests/test_a.py", text),
    ];
    let tree = tree(&files);
    assert_eq!(
        reached(&scan(&tree.sources()), "tests/test_a.py"),
        expected,
        "{text}"
    );
}

#[test]
fn every_form_of_an_import_is_found() {
    let one = ["app/__init__.py", "app/one.py"];
    for text in [
        "import app.one",
        "import os, app.one as one",
        "from app import one",
        "from app import (\n    nothing,  # a word\n    one as first,\n)",
        "from app \\\n    import one",
        "from app import nothing, \\\n    one",
        "from app.one import name",
        "def f():\n    from app.one import name",
        "if TYPE_CHECKING: import app.one",
        "x = 1; import app.one",
        "import app.one.Name",
        "CODE = '''\nimport app.one\n'''",
        "CODE = 'import app.one; app.one.f()'",
        "CODE = \"from app import one\"",
    ] {
        reaches(text, &one);
    }
    reaches(
        "import app.deep.three",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    reaches("import os\nimportant = 1\n# no file here", &[]);
}

#[test]
fn a_text_that_names_a_module_counts() {
    let one = ["app/__init__.py", "app/one.py"];
    reaches("mock.patch('app.one.Name.method')", &one);
    reaches("pytest_plugins = ['app.one']", &one);
    reaches("run(['python', '-m', 'app.one'])", &one);
    reaches("run('python -m app.one --flag')", &one);
    reaches("load('app.one:main')", &one);
    reaches("importlib.import_module('app.one')", &one);
    reaches("f'app.one.{name}'", &one);
    reaches(
        "f'app.deep.th{name}'",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    reaches(
        "'app.deep.th%s' % name",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    // The end of the name is computed, so each module below can be meant.
    let all = [
        "app/__init__.py",
        "app/deep/__init__.py",
        "app/deep/three.py",
        "app/one.py",
        "app/two.py",
    ];
    reaches("f'app.{name}'", &all);
}

#[test]
fn relative_imports_start_at_the_file() {
    let files = [
        ("app/__init__.py", "from . import one"),
        ("app/one.py", "from .deep.three import x"),
        ("app/two.py", ""),
        ("app/deep/__init__.py", ""),
        (
            "app/deep/three.py",
            "from ..two import y\nfrom .. import four",
        ),
        ("app/four.py", ""),
        ("app/five.py", ""),
        ("test_a.py", "import app"),
    ];
    let found = scan(&tree(&files).sources());
    let expected = [
        "app/__init__.py",
        "app/deep/__init__.py",
        "app/deep/three.py",
        "app/four.py",
        "app/one.py",
        "app/two.py",
    ];
    assert_eq!(reached(&found, "test_a.py"), expected);
    let way = [
        "test_a.py:1 imports app/__init__.py",
        "app/__init__.py:1 imports app/one.py",
        "app/one.py:1 imports app/deep/three.py",
        "app/deep/three.py:2 imports app/four.py",
    ];
    assert_eq!(chain(&found, "test_a.py", "app/four.py"), way);
}

#[test]
fn names_that_a_package_lists_are_its_modules() {
    let files = [
        (
            "app/__init__.py",
            "__all__ = ['one']\nLAZY = {'Name': '.two'}",
        ),
        ("app/one.py", ""),
        ("app/two.py", ""),
        ("app/three.py", ""),
        ("test_a.py", "from app import *"),
    ];
    let found = scan(&tree(&files).sources());
    assert_eq!(
        reached(&found, "test_a.py"),
        ["app/__init__.py", "app/one.py", "app/two.py"]
    );
}

#[test]
fn test_code_reaches_the_files_that_its_paths_name() {
    reaches(
        "run('app/deep/three.py')",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    reaches("run('python ./other.py --flag')", &["other.py"]);
    reaches(
        "open(f'app/deep/{name}.py')",
        &[
            "app/__init__.py",
            "app/deep/__init__.py",
            "app/deep/three.py",
        ],
    );
    // The project's own code names many folders and runs none.
    let files = [
        ("app.py", "PATH = 'data'"),
        ("data/x.py", ""),
        ("t/test_b.py", "import app"),
    ];
    assert_eq!(
        reached(&scan(&tree(&files).sources()), "t/test_b.py"),
        ["app.py"]
    );
}

#[test]
fn what_test_code_does_not_name_is_everything() {
    for (line, why) in [
        ("importlib.import_module(name)", "computed"),
        ("import_module('app.' + name)", "computed"),
        ("import_module(f'app.{name}')", "computed"),
        ("from importlib import import_module as load", "computed"),
        ("load = importlib.import_module", "computed"),
        ("list(map(import_module, names))", "computed"),
        ("__import__(name)", "computed"),
        ("runpy.run_path(path)", "computed"),
        ("pytest.importorskip(name)", "computed"),
        ("for path in HERE.rglob('*.py'): ...", "walks"),
        ("os.walk(top)", "walks"),
        ("glob.glob(pattern)", "walks"),
        ("from .nothing import x", "relative"),
    ] {
        let text = format!("import os\n{line}\n");
        let files = [
            ("app.py", ""),
            ("tests/helper.py", text.as_str()),
            ("tests/test_a.py", "import helper"),
        ];
        let found = scan(&tree(&files).sources());
        wide(&found, "tests/test_a.py", ("tests/helper.py", 2), why);
    }
    let files = [("app.py", ""), ("tests/test_a.py", "HERE = __file__")];
    wide(
        &scan(&tree(&files).sources()),
        "tests/test_a.py",
        ("tests/test_a.py", 0),
        "own path",
    );
}

#[test]
fn what_stays_narrow_in_test_code() {
    reaches(
        "from importlib import import_module\nimport_module('other')",
        &["other.py"],
    );
    reaches("ast.walk(tree)", &[]);
    reaches("HERE = Path(__file__) / 'other.py'", &["other.py"]);
}

#[test]
fn a_computed_import_in_the_projects_own_code_is_left_to_the_loaded_modules() {
    let files = [
        (
            "app/__init__.py",
            "def __getattr__(name): return import_module(name)\nos.walk(top)",
        ),
        ("other.py", ""),
        ("tests/test_a.py", "import app"),
    ];
    assert_eq!(
        reached(&scan(&tree(&files).sources()), "tests/test_a.py"),
        ["app/__init__.py"]
    );
}

#[test]
fn the_nearest_of_some_files_is_the_fewest_steps_to_one_of_them() {
    let files = [
        ("app/__init__.py", ""),
        ("app/one.py", "from . import two"),
        ("app/two.py", ""),
        ("app/far.py", ""),
        ("test_a.py", "from app import one"),
        ("test_b.py", ""),
    ];
    let found = scan(&tree(&files).sources());
    assert_eq!(found.nearest("test_a.py", ["test_a.py"]), Some(0));
    assert_eq!(found.nearest("test_a.py", ["app/one.py"]), Some(1));
    assert_eq!(found.nearest("test_a.py", ["app/two.py"]), Some(2));
    assert_eq!(
        found.nearest("test_a.py", ["app/two.py", "app/one.py"]),
        Some(1)
    );
    // No known way, a file that is not there, and a test that no scan knows say nothing.
    assert_eq!(found.nearest("test_a.py", ["app/far.py"]), None);
    assert_eq!(found.nearest("test_a.py", ["gone.py"]), None);
    assert_eq!(found.nearest("test_b.py", ["app/one.py"]), None);
    assert_eq!(found.nearest("test_new.py", ["app/one.py"]), None);
}
