//! What counts as proof in each language.

use super::super::uncovered;
use super::{GO_TEST, RUST_TEST, all_built, check, given, left, names, targets, tree};
use crate::config::{Find, LoadOptions, PROJECT_FILE, load};

#[test]
fn python_needs_settings_or_the_dependency_and_a_test_file() {
    let of = |manifest: &str, test: &str| {
        targets(&all_built(&[("pyproject.toml", manifest), (test, "")]))
    };
    let pytest = "[target.python]\nrunner = \"pytest\"";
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
        "[tool.ruff]\n",
    ] {
        assert_eq!(of(manifest, "tests/test_a.py"), "", "{manifest}");
    }
    for (file, text, found) in [
        ("pytest.ini", "", true),
        ("setup.cfg", "[metadata]\n[tool:pytest]\n", true),
        ("setup.cfg", "[metadata]\n", false),
        ("tox.ini", "[tox]\n", false),
    ] {
        let given = all_built(&[(file, text), ("test_a.py", "")]);
        assert_eq!(
            targets(&given),
            if found { pytest } else { "" },
            "{file} {text}"
        );
    }
}

#[test]
fn pytest_starts_from_the_environment_that_the_lockfile_names() {
    let command = |files: &[(&str, &str)]| {
        let found = given(files, &|_| false);
        found
            .targets
            .last()
            .expect("a target")
            .config
            .command
            .clone()
            .expect("a command")
            .value
            .join(" ")
    };
    let project = ("core/pyproject.toml", "[tool.pytest]\n");
    let test = ("core/test_a.py", "");
    assert_eq!(command(&[project, test]), "python -m pytest");
    assert_eq!(
        command(&[project, test, ("core/uv.lock", "")]),
        ".venv/bin/python -m pytest"
    );
    assert_eq!(
        command(&[project, test, ("uv.lock", "")]),
        "../.venv/bin/python -m pytest"
    );
}

#[test]
fn rust_gives_a_target_for_each_workspace_and_for_a_package_outside_one() {
    let found = all_built(&[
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
    assert_eq!(
        targets(&found),
        r#"[target.rust]
runner = "rust"
packages = ["*"]
[target.rust-demo]
runner = "rust"
cwd = "demo"
manifest = "demo/Cargo.toml""#
    );
    // A target without a test is red for ever.
    assert!(
        left(&found)[0].starts_with("shell/Cargo.toml: no test function"),
        "{:?}",
        left(&found)
    );
}

#[test]
fn go_needs_a_test_file_of_the_module_itself() {
    for file in ["sub/a_test.go", "_x/a_test.go", ".x/a_test.go", "a.go"] {
        let found = all_built(&[
            ("go.mod", "module x\n"),
            ("sub/go.mod", "module y\n"),
            (file, GO_TEST),
        ]);
        assert!(
            found.targets.iter().all(|target| target.name != "go"),
            "{file}"
        );
    }
}

#[test]
fn cmake_gives_its_top_project_when_the_tree_declares_tests() {
    let top = (
        "CMakeLists.txt",
        "project(x)\n# enable_testing()\nadd_subdirectory(t)\n",
    );
    assert_eq!(
        all_built(&[top, ("t/CMakeLists.txt", "add_library(a)\n")])
            .targets
            .len(),
        0
    );
    let tests = ("t/CMakeLists.txt", "  Add_Test (NAME a COMMAND a)\n");
    assert_eq!(
        targets(&all_built(&[top, tests])),
        "[target.cmake]\nrunner = \"cmake\""
    );

    // Each preset may build and run other tests, so a person chooses.
    let presets = ("CMakePresets.json", r#"{"testPresets": [{"name": "t"}]}"#);
    let found = all_built(&[top, tests, presets]);
    assert_eq!(found.targets.len(), 0);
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
    let today = given(&[tests, solution, ("src/deep/Other.sln", "")], &|_| false);
    assert_eq!(
        targets(&today),
        "[target.dotnet-src]\nrunner = \"command\"\ncwd = \"src\"\ncommand = [\"dotnet\", \"test\", \"Shop.slnx\"]"
    );
    let later = all_built(&[tests, solution]);
    assert!(
        targets(&later).contains("runner = \"dotnet\""),
        "{}",
        targets(&later)
    );

    // `dotnet test` passes on a solution that holds no test.
    let app = ("src/Shop.csproj", "<Project />");
    let found = all_built(&[tests, app, ("src/Shop.sln", "Shop.csproj")]);
    assert_eq!((found.targets.len(), left(&found).len()), (0, 1));
    let found = all_built(&[tests, solution, ("src/All.sln", "Shop.Tests.csproj")]);
    assert_eq!(found.targets.len(), 0);
    assert!(
        left(&found)[0].contains("solutions src/All.sln, src/Shop.slnx; choose one"),
        "{:?}",
        left(&found)
    );
}

#[test]
fn unity_is_named_and_its_generated_solution_is_no_target() {
    let found = all_built(&[
        (
            "Game/ProjectSettings/ProjectVersion.txt",
            "m_EditorVersion: 6000.1\n",
        ),
        ("Game/Game.sln", "Tests.csproj"),
        ("Game/Tests.csproj", "nunit"),
    ]);
    assert_eq!(found.targets.len(), 0);
    assert!(
        left(&found)[0].contains("batch-mode line"),
        "{:?}",
        left(&found)
    );
}

#[test]
fn check_names_a_project_that_no_target_covers() {
    let files = [
        ("go.mod", "module x\n"),
        ("a_test.go", GO_TEST),
        ("tools/package.json", r#"{"scripts": {"test": "mocha"}}"#),
    ];
    let dir = tree(&files);
    let found = super::super::scan(dir.path(), &names(&files));
    assert_eq!(
        uncovered(&found, &check(dir.path(), &found, &files)),
        [""; 0]
    );

    let hints = |config: &str| {
        let file = dir.path().join(PROJECT_FILE);
        crate::config::migrate::write_test_project(&file, config).expect("config");
        uncovered(
            &found,
            &load(&LoadOptions::files_only(Find::File(file))).expect("loads"),
        )
    };
    let go = "[boundary.backend]\npaths=['*.go','go.mod']\n[target.go]\nboundary='backend'\nrunner = 'go'\n";
    let missed = hints(go);
    assert_eq!(missed.len(), 1);
    assert!(
        missed[0].starts_with("`tools/package.json` has tests and no target covers it"),
        "{missed:?}"
    );
    let ignored = format!("[[rule]]\npaths = ['tools/**']\nignore = true\n{go}");
    assert_eq!(hints(&ignored), [""; 0]);
    let wide = format!(
        "{go}[target.all]\nboundary='backend'\nrunner = 'command'\ncommand = ['make', 'test']\n"
    );
    assert_eq!(hints(&wide), [""; 0]);
    let opened = "[boundary.js]\npaths=['tools/**']\n[target.tools]\nboundary='js'\nrunner = 'command'\ncwd = './tools/'\ncommand = ['make']\n";
    assert_eq!(hints(opened).len(), 1, "the Go module");
}
