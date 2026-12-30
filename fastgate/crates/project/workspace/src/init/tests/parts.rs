//! The file of a boundary: what it says, and what it leaves to the reader of the config.

use super::{GO_TEST, RUST_TEST, boundaries, checked, checks, given, names, tree};

fn text(files: &[(&str, &str)]) -> String {
    boundaries(&given(files))
}

#[test]
fn one_project_of_each_language_gives_two_lines() {
    let vitest = r#"{"devDependencies": {"vitest": "4"}, "scripts": {"test": "vitest run"}}"#;
    for (language, files) in [
        (
            "rust",
            &[
                ("Cargo.toml", "[package]\nname = 'x'\n"),
                ("src/lib.rs", RUST_TEST),
            ][..],
        ),
        (
            "python",
            &[("pyproject.toml", "[tool.pytest]\n"), ("test_a.py", "")],
        ),
        (
            "typescript",
            &[
                ("package.json", vitest),
                ("tsconfig.json", "{}"),
                ("a.test.ts", ""),
            ],
        ),
        ("javascript", &[("package.json", vitest), ("a.test.js", "")]),
        ("go", &[("go.mod", "module x\n"), ("a_test.go", GO_TEST)]),
        ("c", &[("CMakeLists.txt", "enable_testing()\n")]),
        (
            "csharp",
            &[
                ("Shop.sln", "Tests/Tests.csproj"),
                ("Tests/Tests.csproj", "xunit"),
            ],
        ),
    ] {
        let want = format!("== {language}\npaths: [\"**\"]\nlanguage: {language}\n");
        assert_eq!(text(files), want);
    }
}

#[test]
fn the_generated_gate_keeps_the_format_of_oxfmt() {
    let found = given(&[("go.mod", "module shop\n"), ("a_test.go", GO_TEST)]);
    // The output of oxfmt 0.81.0 with its default YAML settings.
    let gate = "gate:\n  without: [lint, typecheck] # no check runs for it yet. Remove the word when you add one\n";
    assert!(found.project.ends_with(gate), "{}", found.project);
    assert!(boundaries(&found).contains("paths: [\"**\"]\n"));
}

#[test]
fn two_languages_in_one_folder_give_two_boundaries() {
    let found = text(&[
        ("native/Cargo.toml", "[package]\nname = 'native'\n"),
        ("native/src/lib.rs", RUST_TEST),
        ("native/pyproject.toml", "[tool.pytest]\n"),
        ("native/test_native.py", ""),
    ]);
    let want = "\
== native
paths: [native/**]
language: rust
== native-python
paths: [native/**]
language: python
";
    assert_eq!(found, want);
}

/// The checks that come by themselves are the reason that the files are so short.
#[test]
fn each_tool_of_the_project_gives_its_check() {
    for (files, want) in [
        (
            &[
                ("Cargo.toml", "[package]\nname = 'x'\n"),
                ("src/lib.rs", RUST_TEST),
            ][..],
            // Clippy checks the types too, so a type check of its own would do that twice.
            &["rust.format", "rust.lint", "rust.unit"][..],
        ),
        (
            &[
                (
                    "pyproject.toml",
                    "[dependency-groups]\ndev = ['pytest', 'ruff', 'mypy']\n",
                ),
                ("test_a.py", ""),
            ],
            &["python.lint", "python.typecheck", "python.unit"],
        ),
        (
            &[("go.mod", "module x\n"), ("a_test.go", GO_TEST)],
            &["go.unit"],
        ),
    ] {
        let dir = tree(files);
        let found = crate::init::scan(dir.path(), &names(files));
        assert_eq!(checks(&checked(dir.path(), &found, files)), want);
    }
}

#[test]
fn typescript_without_a_project_above_the_code_needs_its_own_command() {
    let manifest = r#"{"scripts":{"test":"jest"},"devDependencies":{"typescript":"5"}}"#;
    let files = [
        ("web/package.json", manifest),
        ("web/src/tsconfig.json", "{}"),
        ("web/tests/tsconfig.json", "{}"),
        ("web/tests/a.test.ts", ""),
    ];
    let found = given(&files);
    let text = boundaries(&found);
    assert!(text.contains("typecheck: false"), "{text}");
    assert!(text.contains("tsconfig.json") && text.contains("custom"));
    assert!(found.project.contains("without: [lint, typecheck]"));
    assert!(super::left(&found).iter().any(|s| s.contains("typecheck")));

    let inherited = given(&[&files[..], &[("tsconfig.json", "{}")]].concat());
    assert!(!boundaries(&inherited).contains("typecheck: false"));
    assert!(inherited.project.contains("without: [lint]"));
}
