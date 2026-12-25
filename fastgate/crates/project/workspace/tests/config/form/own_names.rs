//! Tests with names of the project's own, from the settings of the test tool. One that fastgate
//! would not know is a test that nobody runs.

use super::Project;
use fastgate_workspace::config::{PytestWorkers, RunKind, SuiteTool};

/// The files that the boundary `a` hands to its tool, in a project with these settings. An error
/// is its text.
fn handed(language: &str, settings: (&str, &str), list: &str, files: &[&str]) -> String {
    let text = format!(
        "language: {language}\npaths: {list}\nlint: false\nformat: false\ntypecheck: false\n"
    );
    let mut all: Vec<(&str, &str)> = files.iter().map(|file| (*file, "")).collect();
    let package = r#"{ "devDependencies": { "TOOL": "1" } }"#;
    let tool = if settings.0.contains("jest") {
        "jest"
    } else {
        "vitest"
    };
    let package = package.replace("TOOL", tool);
    if language != "python" {
        all.push(("package.json", &package));
    }
    all.extend([settings, (".fastgate/boundaries/a.yaml", &text)]);
    let loaded = match Project::new(&all).load() {
        Ok(loaded) => loaded,
        Err(faults) => return super::texts(&faults).join("\n"),
    };
    let Some(target) = loaded.project.target.get("a.unit") else {
        return "no tests".to_owned();
    };
    let paths = target.value.paths.iter().map(|at| at.value.as_str());
    paths.collect::<Vec<_>>().join(" ")
}

const LEAVES_OUT: &str = "[a/**, \"!a/made/**\"]";

#[test]
fn pytests_own_names_are_tests() {
    let files = [
        "a/check_b.py",
        "a/test_a.py",
        "a/sub/code.py",
        "a/made/check_c.py",
    ];
    let ini = "[pytest]\n# names\npython_files =\n    check_*.py\n    *_spec.py\naddopts = -q\n";
    let toml = "[tool.pytest.ini_options]\npython_files = [\"check_*.py\", \"test_*.py\"]\n";
    let word = "[tool.pytest.ini_options]\npython_files = \"a/s*.py\"\n";
    for (settings, expected) in [
        (("pytest.ini", ini), "a/check_b.py"),
        (("pyproject.toml", toml), "a/check_b.py a/test_a.py"),
        (("pyproject.toml", word), "a/sub/code.py"),
        (
            ("setup.cfg", "[tool:pytest]\npython_files: check_*.py\n"),
            "a/check_b.py",
        ),
        (
            ("tox.ini", "[tox]\npython_files = check_*.py\n"),
            "a/test_a.py",
        ),
        (
            ("a/pytest.ini", "[pytest]\naddopts = --doctest-modules\n"),
            "check_b.py sub/code.py test_a.py",
        ),
    ] {
        assert_eq!(
            handed("python", settings, LEAVES_OUT, &files),
            expected,
            "{settings:?}"
        );
    }
    let own = handed(
        "python",
        ("pytest.ini", ini),
        "[a/**, b/**]",
        &["a/check_b.py", "b/c.py"],
    );
    assert_eq!(
        own, "a",
        "a folder with tests of these names alone is one with tests"
    );
}

#[test]
fn the_own_names_of_vitest_and_jest_are_tests() {
    let files = [
        "a/b.check.mjs",
        "a/a.test.mjs",
        "a/code.mjs",
        "a/made/c.check.mjs",
    ];
    let both = "a/a.test.mjs a/b.check.mjs";
    let vitest = |test: &str| format!("export default defineConfig({{ test: {{ {test} }} }})\n");
    let list = vitest("include: ['**/*.check.?(c|m)js'], // 'x'\n globals: true");
    let coverage = vitest("coverage: { include: ['a/**'] }");
    let regex = "module.exports = { testRegex: '.*check.*' }\n";
    let globs = "module.exports = { testMatch: ['<rootDir>/a/*.@(check|spec).mjs'] }\n";
    for (file, text, expected) in [
        ("vitest.config.ts", list.as_str(), both),
        ("vitest.slow.config.ts", &list, both),
        ("vitest.config.ts", &coverage, "a/a.test.mjs"),
        ("jest.config.js", globs, both),
    ] {
        let handed = handed("javascript", (file, text), LEAVES_OUT, &files);
        assert_eq!(handed, expected, "{text}");
    }
    let unread = vitest("include: names.map(one => `**/*.${one}.mjs`)");
    for (file, text, says) in [
        ("vitest.config.ts", unread.as_str(), "Write `include` there"),
        ("jest.config.js", regex, "Write `testMatch` there"),
    ] {
        let fault = handed("javascript", (file, text), LEAVES_OUT, &files);
        assert!(
            fault.contains("a.yaml:2") && fault.contains(says),
            "{fault}"
        );
        assert_eq!(handed("javascript", (file, text), "[a/**]", &files), "a");
    }
}

/// Whoever names files with a glob of their own says that they are tests.
#[test]
fn a_group_gets_the_files_that_its_own_glob_names() {
    let text = "language: python\npaths: [a/**]\nlint: false\nformat: false\ntypecheck: false\n\
                test: { unit: { files: [a/check_*.py, \"a/sub/*.py\"] } }\n";
    let files = [
        "a/check_b.py",
        "a/other.py",
        "a/sub/code.py",
        "a/sub/test_c.py",
    ];
    let mut all: Vec<(&str, &str)> = files.iter().map(|file| (*file, "")).collect();
    all.extend([("pytest.ini", ""), (".fastgate/boundaries/a.yaml", text)]);
    let loaded = Project::new(&all).loaded();
    let paths = loaded.project.target["a.unit"].value.paths.iter();
    let paths: Vec<_> = paths.map(|at| at.value.as_str()).collect();
    assert_eq!(paths, ["a/check_b.py", "a/sub/test_c.py"]);
}

/// pytest puts the words of its settings before those of its command line, and it reads one file:
/// that of the nearest folder with settings, from the one that holds all its tests upward.
#[test]
fn pytests_own_settings_say_how_many_workers_it_starts() {
    let auto = PytestWorkers::Told(u32::MAX);
    let four = PytestWorkers::Fixed(4);
    let none = PytestWorkers::Fixed(0);
    let project = "[tool.pytest.ini_options]\naddopts = \"-q -n auto\"\n";
    let list = "[tool.pytest.ini_options]\naddopts = [\"-q\", \"-n\", \"auto\"]\n";
    let ini = "[pytest]\naddopts =\n    -q\n    -n 4\n";
    let quiet = "[pytest]\naddopts = -q\n";
    let flags = |words: &str| format!("test: {{ unit: {{ flags: [{words}] }} }}\n");
    let variable = |words: &str| format!("env: {{ PYTEST_ADDOPTS: \"{words}\" }}\n");
    type Files<'a> = &'a [(&'a str, &'a str)];
    let cases: [(Files<'_>, String, PytestWorkers); 14] = [
        (&[], String::new(), none),
        (&[("pyproject.toml", project)], String::new(), auto),
        (&[("pyproject.toml", list)], String::new(), auto),
        (&[("pytest.ini", ini)], String::new(), four),
        (&[("tox.ini", ini)], String::new(), four),
        (
            &[("setup.cfg", "[tool:pytest]\naddopts = -n 4\n")],
            String::new(),
            four,
        ),
        // The one of two files in a folder that pytest takes.
        (
            &[("pyproject.toml", project), ("pytest.ini", ini)],
            String::new(),
            four,
        ),
        (
            &[("pyproject.toml", project), ("tox.ini", ini)],
            String::new(),
            auto,
        ),
        // The nearest folder alone, also when it says nothing of workers.
        (
            &[("pyproject.toml", project), ("a/pytest.ini", ini)],
            String::new(),
            four,
        ),
        (
            &[("pyproject.toml", project), ("a/pytest.ini", quiet)],
            String::new(),
            none,
        ),
        // One below the folder that holds all the tests is not looked at.
        (
            &[("pyproject.toml", project), ("a/sub/tox.ini", ini)],
            String::new(),
            auto,
        ),
        (&[("pytest.ini", ini)], flags("-n0"), none),
        (&[("pytest.ini", ini)], variable("-n auto"), auto),
        (
            &[("pytest.ini", quiet)],
            variable("-n auto") + &flags("--numprocesses=4"),
            four,
        ),
    ];
    for (settings, more, expected) in cases {
        let text = format!(
            "language: python\npaths: [a/**]\nlint: false\nformat: false\ntypecheck: false\n{more}"
        );
        let mut files = vec![("a/test_a.py", ""), ("a/sub/test_b.py", "")];
        files.extend(settings);
        files.push((".fastgate/boundaries/a.yaml", &text));
        let run = &Project::new(&files).loaded().config.runs["a.unit"];
        let RunKind::Suite(suite) = &run.kind else {
            panic!("{run:?}");
        };
        let SuiteTool::Pytest { workers, .. } = suite.tool else {
            panic!("{suite:?}");
        };
        assert_eq!(workers, expected, "{settings:?} {more}");
    }
}

/// A list of files has its settings where all of them lie together.
#[test]
fn pytest_looks_for_its_settings_from_the_folder_that_holds_all_its_files() {
    let ini = "[pytest]\naddopts = -n 4\n";
    for (files, settings, expected) in [
        ("[a/one/test_a.py]", "a/one/tox.ini", 4),
        ("[a/one/test_a.py, a/two/test_b.py]", "a/one/tox.ini", 0),
        ("[a/one/test_a.py, a/two/test_b.py]", "a/tox.ini", 4),
        ("[a/one/**, a/one/sub/**]", "a/one/tox.ini", 4),
    ] {
        let text = format!(
            "language: python\npaths: {files}\nlint: false\nformat: false\ntypecheck: false\n"
        );
        let all = [
            ("a/one/test_a.py", ""),
            ("a/one/sub/test_c.py", ""),
            ("a/two/test_b.py", ""),
            (settings, ini),
            (".fastgate/boundaries/a.yaml", &text),
        ];
        let run = &Project::new(&all).loaded().config.runs["a.unit"];
        let workers = match &run.kind {
            RunKind::Suite(suite) => suite.own_width().unwrap_or_default(),
            _ => panic!("{run:?}"),
        };
        assert_eq!(workers, expected, "{files} {settings}");
    }
}
