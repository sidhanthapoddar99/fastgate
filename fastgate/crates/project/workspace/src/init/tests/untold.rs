//! Test files that no manifest speaks of. `given` loads every config, and the loader refuses one
//! that leaves a test file to nobody, so each tree here is a proof of its own.

use super::{boundaries, checked, checks, given, left, names, tree};
use crate::init::scan;

const RUFF: &str = "[tool.ruff]\n";
const OXLINT: &str = r#"{"devDependencies": {"oxlint": "1"}}"#;

fn has(files: &[(&str, &str)]) -> Vec<String> {
    let dir = tree(files);
    let found = scan(dir.path(), &names(files));
    let loaded = checked(dir.path(), &found, files);
    checks(&loaded).into_iter().map(str::to_owned).collect()
}

#[test]
fn pytest_counts_wherever_the_project_names_it() {
    let test = ("tests/test_a.py", "");
    let project = ("pyproject.toml", RUFF);
    for file in [
        ("tests/conftest.py", ""),
        ("requirements-dev.txt", "ruff\npytest>=8  # the tests\n"),
        ("requirements/dev.txt", "-r base.txt\npytest\n"),
        ("requirements/requirements-dev.txt", "pytest\n"),
    ] {
        assert_eq!(
            has(&[project, test, file]),
            ["python.lint", "python.unit"],
            "{file:?}"
        );
    }
    let poetry = "[tool.poetry.group.dev.dependencies]\npytest = \"^8\"\n";
    assert_eq!(has(&[("pyproject.toml", poetry), test]), ["python.unit"]);
    assert_eq!(
        has(&[("requirements.txt", "pytest\n"), test]),
        ["python.unit"]
    );
    let above = [
        ("requirements.txt", "pytest\n"),
        ("shop/pyproject.toml", RUFF),
        ("shop/test_a.py", ""),
    ];
    assert_eq!(has(&above), ["shop.lint", "shop.unit"]);
}

#[test]
fn tests_that_no_known_tool_runs_are_told_and_stay_off() {
    for (language, manifest, test, way) in [
        (
            "python",
            ("pyproject.toml", RUFF),
            "tests/test_a.py",
            "nothing here names pytest; take this line out to run the tests with it",
        ),
        (
            "typescript",
            ("package.json", OXLINT),
            "src/a.test.ts",
            "no test tool was found; name one in languages/typescript.yaml, then take this line out",
        ),
        (
            "javascript",
            ("package.json", OXLINT),
            "fixtures/__tests__/a.js",
            "no test tool was found; name one in languages/javascript.yaml, then take this line out",
        ),
    ] {
        let code = if language == "python" { "a.py" } else { "a.js" };
        let found = given(&[manifest, (test, ""), (code, "")]);
        let want =
            format!("== {language}\npaths: [\"**\"]\nlanguage: {language}\ntest: false  # {way}\n");
        assert_eq!(boundaries(&found), want);
        let told = format!(
            "{}: nothing in the project says what runs its tests, such as `{test}`",
            manifest.0
        );
        assert_eq!(left(&found), [told]);
        assert!(
            !boundaries(&given(&[manifest, (code, "")])).contains("test:"),
            "it has none"
        );
    }
}

/// The root would run them a second time, or find no tool for them.
#[test]
fn a_root_leaves_the_tests_of_its_packages_to_them() {
    let vitest = r#"{"scripts": {"test": "vitest run"}}"#;
    let own = r#"{"scripts": {"test": "node run-tests.js"}}"#;
    let tools = r#"{"devDependencies": {"oxlint": "1", "vitest": "4"}}"#;
    for root in [OXLINT, tools] {
        for package in [vitest, own] {
            let found = given(&[
                ("package.json", root),
                ("tool.js", ""),
                ("web/package.json", package),
                ("web/a.test.js", ""),
            ]);
            let root = boundaries(&found);
            let root = root
                .split("== ")
                .find(|text| text.starts_with("javascript\n"));
            let line = "test: false  # other parts run the tests in here\n";
            assert!(
                root.is_some_and(|root| root.ends_with(line)),
                "{}",
                boundaries(&found)
            );
            assert_eq!(left(&found), [""; 0]);
        }
    }
}

/// Two packages that need each other share their files, so each one says that it has tests.
#[test]
fn packages_that_need_each_other_keep_their_own_tests() {
    let one = r#"{"name": "one", "scripts": {"test": "vitest run"}, "devDependencies": {"two": "*", "vitest": "4"}}"#;
    let two =
        r#"{"name": "two", "dependencies": {"one": "*"}, "devDependencies": {"oxlint": "1"}}"#;
    let files = [
        ("one/package.json", one),
        ("one/a.test.js", ""),
        ("two/package.json", two),
        ("two/b.test.js", ""),
    ];
    assert_eq!(has(&files), ["one.unit", "two.lint"]);
}
