//! What the names of files and folders alone say, with nothing in the config.

use crate::boundary::Tracking::{Tracked, Untracked};
use crate::boundary::{default_ignored, default_ignored_as, is_code, is_doc};

#[test]
fn documentation_names_do_not_hide_code_with_a_similar_name() {
    for path in [
        "README",
        "README.md",
        "guide.MD",
        "LICENSE",
        "CHANGELOG.rst",
        "docs/notes.txt",
        "docs/site.css",
        "app/docs/shot.png",
        "app/Docs/deep/page.mdx",
    ] {
        assert!(is_doc(path), "{path}");
        assert!(!is_code(path), "{path}");
    }
    for path in [
        "src/reader.rs",
        "src/readme.go",
        "docs_helper.py",
        "license.ts",
        "test.c",
        "app/docs/page.tsx",
        "runner/docs/tests.rs",
        "src/docs/test.py",
        "docs/main.go",
    ] {
        assert!(!is_doc(path), "{path}");
        assert!(is_code(path), "{path}");
    }
}

/// An app below `docs` has its settings there, and an edit to them moves its tests.
#[test]
fn a_project_file_below_docs_is_no_document() {
    for name in [
        "Cargo.toml",
        "pyproject.toml",
        "requirements.txt",
        "pytest.ini",
        "package.json",
        "bun.lock",
        "tsconfig.app.json",
        "go.mod",
        "CMakeLists.txt",
        "app.csproj",
    ] {
        assert!(!is_doc(&format!("web/docs/{name}")), "{name}");
    }
    for name in ["data.json", "book.toml", "index.yaml"] {
        assert!(is_doc(&format!("web/docs/{name}")), "{name}");
    }
}

#[test]
fn ignored_folders_and_outputs_match_at_any_depth() {
    for path in [
        "apps/ui/node_modules/pkg/x.ts",
        "build/log",
        "obj/a",
        "x/.next/p",
        "a/cmake-build-debug/x",
        "t/__pycache__/a",
        ".vscode/x",
        "api/data.log",
        "CHANGELOG.md",
        "x/.DS_Store",
        "a/coverage/report",
        "docs/notes.txt",
    ] {
        assert!(default_ignored(path), "{path}");
    }
    for path in [
        "src/bin/command.rs",
        "x/build.rs",
        "web/targeted.ts",
        "src/old.log.rs",
    ] {
        assert!(!default_ignored(path), "{path}");
    }
}

/// Git tracking says a file is source, so the built-in names leave a tracked file out only when it
/// is a doc. A file Git does not track keeps the whole list.
#[test]
fn the_built_in_list_leaves_a_tracked_file_out_only_as_a_doc() {
    for path in [
        "web/vendor/a.js",
        "tools/bin/run.sh",
        "src/App/obj/x.cs",
        "dist/app.js",
        "x/build",
        "api/data.log",
        "ui/node_modules/pkg/x.js",
        "coverage.xml",
    ] {
        assert!(!default_ignored_as(path, Tracked), "{path}");
        assert!(default_ignored_as(path, Untracked), "{path}");
    }
    for path in [
        "README.md",
        "web/vendor/CHANGELOG.md",
        "docs/notes.txt",
        "LICENSE",
    ] {
        assert!(default_ignored_as(path, Tracked), "{path}");
        assert!(default_ignored_as(path, Untracked), "{path}");
    }
    for path in ["src/bin/command.rs", "web/targeted.ts"] {
        assert!(!default_ignored_as(path, Tracked), "{path}");
        assert!(!default_ignored_as(path, Untracked), "{path}");
    }
}
