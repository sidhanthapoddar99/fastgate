//! `language` and `paths` are enough: each language brings its own checks, and only its own.

use super::Project;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load};

const MAIN: &str = ".fastgate/fastgate.yaml";
const WEB: &str = "{ \"devDependencies\": { \"oxlint\": \"1\", \"oxfmt\": \"1\", \
                   \"typescript\": \"7\", \"vitest\": \"4\" } }\n";
const PYTHON: &str = "[project]\ndependencies = [\"ruff\", \"mypy\", \"pytest\"]\n";
const CARGO: &str = "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

/// The project with this language, or the faults of its config.
fn loaded(language: &str, more: &str, files: &[(&str, &str)]) -> Result<Loaded, String> {
    let boundary = format!("language: {language}\npaths: [api/**]\n{more}");
    let usual = [(MAIN, ""), (".fastgate/boundaries/api.yaml", &boundary)];
    let project = Project::new(&[&usual[..], files].concat());
    let options = LoadOptions::files_only(Find::File(project.root().join(MAIN)));
    load(&options).map_err(|faults| {
        let told = faults.iter().map(|fault| {
            format!(
                "{:?}: {}; {}",
                fault.location,
                fault.cause,
                fault.notes.join("; ")
            )
        });
        told.collect::<Vec<_>>().join("\n")
    })
}

#[test]
fn two_lines_bring_the_checks_of_each_language() {
    let web = |test: &'static str| {
        [
            ("api/package.json", WEB),
            ("api/tsconfig.json", "{}\n"),
            (test, ""),
        ]
    };
    let (typescript, javascript) = (web("api/a.test.ts"), web("api/a.test.js"));
    let all = &["format", "lint", "typecheck", "unit"][..];
    for (language, files, checks) in [
        (
            "rust",
            &[("api/Cargo.toml", CARGO), ("api/src/lib.rs", "")][..],
            &["format", "lint", "unit"][..],
        ),
        (
            "python",
            &[("api/pyproject.toml", PYTHON), ("api/test_a.py", "")],
            &["lint", "typecheck", "unit"],
        ),
        ("typescript", &typescript, all),
        ("javascript", &javascript, &["format", "lint", "unit"]),
        (
            "go",
            &[
                ("api/go.mod", "module api\n"),
                ("api/a_test.go", "package a\n"),
            ],
            &["unit"],
        ),
        ("c", &[("api/CMakeLists.txt", "")], &["unit"]),
        ("csharp", &[("api/a.sln", "")], &["unit"]),
    ] {
        let loaded = loaded(language, "", files).unwrap_or_else(|why| panic!("{language}: {why}"));
        let mut names: Vec<_> = loaded.project.target.keys().collect();
        names.sort();
        let expected: Vec<_> = checks.iter().map(|check| format!("api.{check}")).collect();
        assert_eq!(names, expected.iter().collect::<Vec<_>>(), "{language}");
    }
}

#[test]
fn a_boundary_has_one_language_that_fastgate_knows() {
    for (language, more, says) in [
        (
            "[rust, python]",
            "",
            "one boundary has one language; make a second boundary",
        ),
        (
            "javascript",
            "typecheck: {}\n",
            "JavaScript has no type check",
        ),
        ("unity", "", "`unity` is not allowed; use one of `rust`"),
    ] {
        let fault = loaded(language, more, &[]).err().unwrap_or_default();
        assert!(
            fault.contains(says) && fault.contains("api.yaml"),
            "{language}: {fault}"
        );
    }
}
