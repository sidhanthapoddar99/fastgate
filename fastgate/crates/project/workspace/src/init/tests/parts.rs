//! The file of a boundary: what it says, and what it leaves to the reader of the config.

use super::{GO_TEST, RUST_TEST, boundaries, given};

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
            &[("package.json", vitest), ("tsconfig.json", "{}")],
        ),
        ("javascript", &[("package.json", vitest), ("a.js", "")]),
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
