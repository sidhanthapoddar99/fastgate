//! Test files whose tool the project does not name. Tests that nothing runs would look like tests
//! that passed.

use super::{Project, names};

const PYTEST: &str = "def test_total():\n    assert False\n";

/// A boundary `shop` with `more` lines, beside these files.
fn project(language: &str, more: &str, files: &[(&str, &str)]) -> Project {
    let text = format!(
        "language: {language}\npaths: [shop/**]\nlint: false\nformat: false\ntypecheck: false\n{more}"
    );
    let boundary = [(".fastgate/boundaries/shop.yaml", text.as_str())];
    Project::new(&[files, &boundary].concat())
}

/// pytest is the only tool of Python, so its file names are enough, wherever the project names it.
#[test]
fn a_python_test_has_its_group_wherever_the_project_names_pytest() {
    for test in ["shop/tests/test_shop.py", "shop/total_test.py"] {
        let files = [
            ("requirements-dev.txt", "pytest==9.0.0\n"),
            ("shop/pyproject.toml", "[project]\nname = \"shop\"\n"),
            (test, PYTEST),
        ];
        assert_eq!(
            names(&project("python", "", &files).loaded()),
            ["shop.unit"],
            "{test}"
        );
    }
    let without = project("python", "", &[("shop/shop.py", "")]);
    assert!(names(&without.loaded()).is_empty());
}

#[test]
fn a_test_without_a_known_tool_is_a_fault_with_the_line_to_write() {
    for (language, file, says) in [
        (
            "typescript",
            "shop/a.test.ts",
            "`tools: { test: vitest }` in `.fastgate/languages/typescript.yaml`",
        ),
        (
            "javascript",
            "shop/__tests__/a.js",
            "`.fastgate/languages/javascript.yaml`",
        ),
        (
            "rust",
            "shop/src/lib.rs",
            "Add the package's `Cargo.toml` to `paths`",
        ),
    ] {
        let files = [("shop/package.json", "{}"), (file, "")];
        let faults = project(language, "", &files).faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        for says in ["shop.yaml:1: ", file, says, "`test: false`"] {
            assert!(faults[0].contains(says), "{says}: {faults:?}");
        }
        assert!(names(&project(language, "test: false\n", &files).loaded()).is_empty());
    }
    let none = project(
        "typescript",
        "",
        &[("shop/package.json", "{}"), ("shop/a.ts", "")],
    );
    assert!(names(&none.loaded()).is_empty());
}

/// A tool looks in its own project only, so it would leave out a test beside it without a word.
#[test]
fn a_test_in_none_of_the_projects_is_a_fault() {
    let project = |more: &str| {
        let shop = format!(
            "language: typescript\npaths: [shop/**, loose/**]\nlint: false\nformat: false\ntypecheck: false\n{more}"
        );
        Project::new(&[
            (
                "shop/package.json",
                r#"{ "devDependencies": { "vitest": "3.0.0" } }"#,
            ),
            ("shop/a.test.ts", ""),
            ("loose/b.test.ts", ""),
            (".fastgate/boundaries/shop.yaml", &shop),
        ])
    };
    let faults = project("").faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    for says in [
        "`loose/b.test.ts`",
        "Name the folder where it runs in `root`, beside `shop`",
    ] {
        assert!(faults[0].contains(says), "{says}: {faults:?}");
    }
    let tool = "root: [shop, loose]\n";
    let faults = project(tool).faults();
    assert!(faults[0].contains("no test tool was found"), "{faults:?}");
}

/// Whoever wrote a command for the tests, or a group in another boundary, has said how they run.
#[test]
fn tests_that_something_else_runs_need_no_word() {
    let own = "custom:\n  all: { type: test, run: [make, test], reads: [] }\n";
    for (language, test) in [
        ("python", "shop/test_a.py"),
        ("typescript", "shop/a.test.ts"),
    ] {
        let files = [(test, ""), ("shop/b.ts", "")];
        assert_eq!(
            names(&project(language, own, &files).loaded()),
            ["shop.all"],
            "{language}"
        );

        let lint = "custom:\n  all: { type: lint, run: [make, lint] }\n";
        let told = project(language, lint, &files).load();
        assert_eq!(told.is_ok(), language == "python", "a lint runs no test");

        let tool = if language == "python" {
            ""
        } else {
            ", tool: vitest"
        };
        for (files, runs) in [
            (String::new(), true),
            (format!(", files: [{test}]"), true),
            (
                ", files: [whole/x.test.ts, whole/test_x.py]".to_owned(),
                false,
            ),
        ] {
            let whole = format!(
                "language: {language}\npaths: [\"**\"]\nlint: false\nformat: false\n\
                 typecheck: false\ntest:\n  every: {{ root: .{tool}{files} }}\n"
            );
            let all = [
                (test, ""),
                ("whole/x.test.ts", ""),
                ("whole/test_x.py", ""),
                (".fastgate/boundaries/whole.yaml", whole.as_str()),
            ];
            let loaded = project(language, "", &all).load();
            let alone = loaded.is_ok_and(|loaded| names(&loaded) == ["whole.every"]);
            assert_eq!(alone, runs, "{language}{files}");
        }
    }
}
