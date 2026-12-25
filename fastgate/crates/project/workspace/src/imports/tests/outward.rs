//! Which imports lead tests out of the files that count for them.

use super::*;

/// Each import that leaves the folder `own/`, as `file:line file`.
fn left(tree: &Tree<'_>, is_python: bool) -> Vec<String> {
    let sources = tree.sources();
    let reach = match is_python {
        true => python::scan(&sources),
        false => js::scan(&sources, false),
    };
    let own = |path: &String| path.starts_with("own/");
    let tests = sources.tests.iter().filter(|path| own(path));
    let steps = reach.outward(&tests.cloned().collect(), |path| path.starts_with("own/"));
    let steps = steps
        .into_iter()
        .filter(|step| !is_python || python::is_found(&sources, step));
    let mut told: Vec<String> = steps
        .map(|step| format!("{}:{} {}", step.from, step.line, step.to))
        .collect();
    told.sort();
    told
}

#[test]
fn an_import_that_leaves_the_counted_files_is_named_once_with_its_line() {
    let python = tree(&[
        ("conftest.py", "import above"),
        ("above.py", ""),
        (
            "own/test_a.py",
            "from own.code import a\nfrom lib.one import b",
        ),
        ("own/code.py", "\nimport lib.two"),
        ("lib/one.py", "import lib.three"),
        ("lib/two.py", ""),
        ("lib/three.py", ""),
        // Python looks in these two places without the folder's name on the line.
        ("own/test_b.py", "import built\nimport named"),
        ("packages/built/pyproject.toml", ""),
        ("packages/built/src/built/__init__.py", ""),
        ("pyproject.toml", "pythonpath = [\"places\"]"),
        ("places/named.py", ""),
        // Another boundary's test leads nobody of `own` anywhere.
        ("lib/test_c.py", "import other"),
        ("other.py", ""),
    ]);
    let expected = [
        "conftest.py:1 above.py",
        "own/code.py:2 lib/two.py",
        "own/test_a.py:2 lib/one.py",
        "own/test_b.py:1 packages/built/src/built/__init__.py",
        "own/test_b.py:2 places/named.py",
    ];
    assert_eq!(left(&python, true), expected);
    let web = tree(&[
        (
            "own/a.test.ts",
            "import { a } from './code.js';\nimport { b } from '@x/lib';",
        ),
        ("own/code.ts", "export * from '../free/a';"),
        ("free/a.ts", "import '../free/b';"),
        ("free/b.ts", ""),
        ("package.json", "{\"workspaces\": [\"lib\"]}"),
        (
            "lib/package.json",
            "{\"name\": \"@x/lib\", \"main\": \"src/index.ts\"}",
        ),
        ("lib/src/index.ts", ""),
    ]);
    let expected = [
        "own/a.test.ts:2 lib/src/index.ts",
        "own/code.ts:1 free/a.ts",
    ];
    assert_eq!(left(&web, false), expected);
}

#[test]
fn a_name_that_may_mean_something_else_leads_nowhere() {
    let text = "import types\n# import lib.one\nimport twice\n\"\"\"For example:\n\
                from lib.one import a\n\"\"\"\nopen('lib/one.py')\n";
    let python = tree(&[
        ("own/test_a.py", text),
        ("tools/types.py", ""),
        ("lib/one.py", ""),
        ("v1/twice/__init__.py", ""),
        ("v2/twice/__init__.py", ""),
    ]);
    assert_eq!(left(&python, true), [""; 0]);
}
