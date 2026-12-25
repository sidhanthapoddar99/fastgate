//! What counts as proof in each language.

use super::{GO_TEST, RUST_TEST, boundaries, checked, given, left, names, tree};
use crate::config::{Find, LoadOptions, load};
use crate::init::{scan, uncovered};
use fastgate_base::config_files::PROJECT;

#[test]
fn python_needs_settings_or_the_dependency_and_a_test_file() {
    let of = |manifest: &str, test: &str| {
        boundaries(&given(&[("pyproject.toml", manifest), (test, "")]))
    };
    let pytest = "== python\npaths: [\"**\"]\nlanguage: python\n";
    for manifest in [
        "[tool.pytest.ini_options]\n",
        "[tool.pytest]\n",
        "[project]\ndependencies = ['PyTest[dev]>=8 ; python_version > \"3\"']\n",
        "[project.optional-dependencies]\ntest = ['pytest']\n",
        "[dependency-groups]\ndev = [{include-group = 'x'}, 'pytest']\n",
    ] {
        assert_eq!(of(manifest, "tests/test_a.py"), pytest, "{manifest}");
        assert_eq!(of(manifest, "tests/a.py"), "", "{manifest}");
    }
    for manifest in [
        "",
        "[project]\nname = 'a'\ndependencies = ['pytest-mock', 'attrs']\n",
        "[tool.black]\n",
    ] {
        assert_eq!(of(manifest, "tests/test_a.py"), "", "{manifest}");
    }
    for (file, text, found) in [
        ("pytest.ini", "", true),
        ("setup.cfg", "[metadata]\n[tool:pytest]\n", true),
        ("setup.cfg", "[metadata]\n", false),
        ("tox.ini", "[tox]\n", false),
    ] {
        let given = given(&[(file, text), ("test_a.py", "")]);
        assert_eq!(!given.parts.is_empty(), found, "{file} {text}");
    }
}

#[test]
fn rust_gives_a_boundary_for_each_workspace_and_for_a_package_outside_one() {
    let found = given(&[
        (
            "Cargo.toml",
            "[package]\nname = 'root'\n[workspace]\nmembers = ['a']\nexclude = ['demo']\n",
        ),
        ("Cargo.lock", ""),
        ("a/Cargo.toml", "[package]\nname = 'a'\n"),
        ("a/src/lib.rs", RUST_TEST),
        ("demo/Cargo.toml", "[package]\nname = 'demo'\n"),
        ("demo/Cargo.lock", ""),
        ("demo/rust-toolchain.toml", ""),
        ("demo/tests/a.rs", RUST_TEST),
        (
            "shell/Cargo.toml",
            "[package]\nname = 'shell'\n[workspace]\n",
        ),
        ("shell/src/main.rs", "fn main() {}\n"),
    ]);
    let want = "\
== rust
paths: [\"*\", a/**]
language: rust
== demo
paths: [demo/**]
language: rust
== shell
paths: [shell/**]
language: rust
test: false  # it has no test yet; take this line out once it has one
";
    assert_eq!(boundaries(&found), want);
}

#[test]
fn go_needs_a_test_file_of_the_module_itself() {
    for file in ["sub/a_test.go", "_x/a_test.go", ".x/a_test.go", "a.go"] {
        let found = given(&[
            ("go.mod", "module x\n"),
            ("sub/go.mod", "module y\n"),
            (file, GO_TEST),
        ]);
        assert!(found.parts.iter().all(|part| part.name != "go"), "{file}");
    }
}

#[test]
fn cmake_gives_its_top_project_when_the_tree_declares_tests() {
    let top = (
        "CMakeLists.txt",
        "project(x)\n# enable_testing()\nadd_subdirectory(t)\n",
    );
    assert_eq!(
        given(&[top, ("t/CMakeLists.txt", "add_library(a)\n")])
            .parts
            .len(),
        0
    );
    let tests = ("t/CMakeLists.txt", "  Add_Test (NAME a COMMAND a)\n");
    assert_eq!(
        boundaries(&given(&[top, tests])),
        "== c\npaths: [\"**\"]\nlanguage: c\n"
    );

    // Each preset may build and run other tests, so a person chooses.
    let presets = ("CMakePresets.json", r#"{"testPresets": [{"name": "t"}]}"#);
    let found = given(&[top, tests, presets]);
    assert_eq!(found.parts.len(), 0);
    assert!(
        left(&found)[0].contains("test presets"),
        "{:?}",
        left(&found)
    );
}

#[test]
fn dotnet_takes_the_one_solution_that_holds_a_test_project() {
    let tests = (
        "src/Shop.Tests/Shop.Tests.csproj",
        "<PackageReference Include=\"xunit.v3\" />",
    );
    let solution = (
        "src/Shop.slnx",
        "<Project Path=\"Shop.Tests/Shop.Tests.csproj\" />",
    );
    let found = given(&[tests, solution, ("src/deep/Other.sln", "")]);
    let want = "== src\npaths: [src/**]\nlanguage: csharp\nroot: src\n";
    assert_eq!(boundaries(&found), want);

    // `dotnet test` passes on a solution that holds no test.
    let app = ("src/Shop.csproj", "<Project />");
    let found = given(&[tests, app, ("src/Shop.sln", "Shop.csproj")]);
    assert_eq!((found.parts.len(), left(&found).len()), (0, 1));
    let found = given(&[tests, solution, ("src/All.sln", "Shop.Tests.csproj")]);
    assert_eq!(found.parts.len(), 0);
    assert!(
        left(&found)[0].contains("solutions src/All.sln, src/Shop.slnx; choose one"),
        "{:?}",
        left(&found)
    );
}

#[test]
fn unity_is_named_and_its_generated_solution_gives_no_boundary() {
    let found = given(&[
        (
            "Game/ProjectSettings/ProjectVersion.txt",
            "m_EditorVersion: 6000.1\n",
        ),
        ("Game/Game.sln", "Tests.csproj"),
        ("Game/Tests.csproj", "nunit"),
    ]);
    assert_eq!(found.parts.len(), 0);
    assert!(
        left(&found)[0].contains("batch-mode line"),
        "{:?}",
        left(&found)
    );
}

#[test]
fn check_names_a_project_that_no_boundary_covers() {
    let files = [
        ("go.mod", "module x\n"),
        ("a_test.go", GO_TEST),
        ("tools/package.json", r#"{"scripts": {"test": "mocha"}}"#),
    ];
    let first = tree(&files);
    let found = scan(first.path(), &names(&files));
    let own = checked(first.path(), &found, &files);
    assert_eq!(uncovered(&found, &own), [""; 0]);

    let hints = |more: &[(&str, &str)]| {
        let dir = tree(&[&files[..], &[(PROJECT, "")], more].concat());
        let options = LoadOptions::files_only(Find::File(dir.path().join(PROJECT)));
        uncovered(&found, &load(&options).expect("loads"))
    };
    let backend = (
        ".fastgate/boundaries/backend.yaml",
        "paths: ['*.go', go.mod]\nlanguage: go\n",
    );
    let missed = hints(&[backend]);
    assert_eq!(missed.len(), 1);
    assert!(
        missed[0].starts_with("`tools/package.json` has tests and no boundary covers them"),
        "{missed:?}"
    );
    assert_eq!(hints(&[backend, (".fastignore", "tools/**\n")]), [""; 0]);
    let tools = (
        ".fastgate/boundaries/tools.yaml",
        "paths: ['tools/**']\ncustom:\n  all:\n    type: test\n    root: tools\n    run: [make]\n",
    );
    assert_eq!(hints(&[backend, tools]), [""; 0]);
    assert_eq!(hints(&[tools]).len(), 1, "the Go module");
}
