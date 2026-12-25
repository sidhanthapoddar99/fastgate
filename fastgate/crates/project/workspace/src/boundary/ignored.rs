//! The common ignore list for boundary selection, cache walks and warnings.

use crate::check::tool::Language;
use crate::config::form::facts::marks_project;
use crate::config::keys::boundaries::Docs;
use crate::imports::suite::Suite;
use crate::imports::{js, python};

/// What Git says of a path, which decides how much of the built-in list applies to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tracking {
    /// Git tracks the path. A caller that cannot tell says this too, so the file counts: a rerun
    /// it did not need costs time, and a file left out could keep a wrong pass.
    Tracked,
    /// Git would add the path, or ignores it.
    Untracked,
}

impl Tracking {
    /// What a listing that keeps Git's untracked names says of a path: whether it is one of them.
    pub fn of(untracked: bool) -> Self {
        match untracked {
            true => Self::Untracked,
            false => Self::Tracked,
        }
    }
}

/// Whether the built-in list leaves `path` out of a boundary that leaves docs out.
pub fn default_ignored_as(path: &str, tracking: Tracking) -> bool {
    builtin_ignored(path, tracking, Docs::Exclude)
}

/// The whole list, as it applies to a file Git does not track in a boundary that leaves docs out.
pub fn default_ignored(path: &str) -> bool {
    builtin_ignored(path, Tracking::Untracked, Docs::Exclude)
}

/// Whether the built-in list leaves `path` out, the one place that decides it. Git tracking is
/// the project's own statement that a file is source, so a tracked file is left out only as a
/// doc; a file Git does not track is left out by every name of the list. `docs = "include"`
/// lifts the doc rules for both and nothing else, so a README inside `target/` stays out. A
/// declaration can force any of these paths back into its boundary.
pub(super) fn builtin_ignored(path: &str, tracking: Tracking, docs: Docs) -> bool {
    match tracking {
        Tracking::Tracked => docs == Docs::Exclude && is_doc(path),
        Tracking::Untracked => listed(path, docs),
    }
}

/// Every name of the list, with the doc rules only when `docs` leaves docs out. Keep source
/// folders that share a name with a build tool's output, such as Rust's `src/bin`.
fn listed(path: &str, docs: Docs) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    ignored_tree(path)
        || matches!(
            name,
            ".DS_Store" | "Thumbs.db" | ".coverage" | "coverage.xml" | "lcov.info"
        )
        || name.ends_with(".log")
        || name.ends_with(".pyc")
        || name.ends_with(".pyo")
        || name.ends_with(".tsbuildinfo")
        || (docs == Docs::Exclude && is_doc(path))
}

/// Whether a walk leaves out all below `path`. A `docs` folder may hold code, so it stays open.
pub(super) fn ignored_tree(path: &str) -> bool {
    let mut parent = "";
    for piece in path.split('/') {
        if ignored_folder(parent, piece) {
            return true;
        }
        parent = piece;
    }
    false
}

fn ignored_folder(parent: &str, name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "vendor"
            | ".venv"
            | "venv"
            | ".pnpm-store"
            | "bower_components"
            | "Pods"
            | "target"
            | "build"
            | "dist"
            | "out"
            | "obj"
            | ".next"
            | ".nuxt"
            | ".svelte-kit"
            | ".turbo"
            | ".parcel-cache"
            | ".gradle"
            | "_build"
            | ".build"
            | ".cache"
            | "__pycache__"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
            | ".tox"
            | ".nox"
            | "coverage"
            | ".nyc_output"
            | "htmlcov"
            | ".idea"
            | ".vscode"
            | ".vite"
            | ".vitest"
            | ".hypothesis"
            | "TestResults"
            | "test-results"
            | ".vs"
            | "CMakeFiles"
            | ".angular"
            | ".yarn-cache"
            | ".turbo-cache"
    ) || name.starts_with("cmake-build-")
        || (name == "bin" && parent != "src")
}

/// Common documentation files, by their names, and below a folder `docs` every file that is neither
/// code nor a project file of a language: a page of a web app may lie at `app/docs/page.tsx`. A name
/// such as `license.ts` is source too.
pub fn is_doc(path: &str) -> bool {
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut folders = folders.split('/');
    doc_name(name)
        || (folders.any(|folder| folder.eq_ignore_ascii_case("docs"))
            && !is_code(name)
            && !project_file(name))
}

/// Whether the file only tells Git or an editor something, and no program of the project reads it.
pub fn is_for_editors(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    matches!(
        name,
        ".editorconfig" | ".gitkeep" | ".keep" | ".mailmap" | ".git-blame-ignore-revs"
    )
}

/// Whether a language or its test tool takes the project, its settings or its packages from a file
/// with this name.
fn project_file(name: &str) -> bool {
    let packages = [&python::PACKAGES[..], &js::PACKAGES];
    marks_project(name)
        || [Suite::Python, Suite::Web]
            .into_iter()
            .any(|suite| suite.parent_config(name))
        || packages.into_iter().flatten().any(|known| *known == name)
}

/// Whether its own name says that a file is a document, such as a README or a licence. The other
/// docs are data and pictures below a folder `docs`, and a test may read one.
pub fn is_document(path: &str) -> bool {
    doc_name(path.rsplit('/').next().unwrap_or(path))
}

fn doc_name(name: &str) -> bool {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let among = |word: &str, set: &[&str]| set.iter().any(|base| word.eq_ignore_ascii_case(base));
    among(extension, &["md", "markdown", "mdown", "mkd"])
        || (among(extension, &["", "txt", "rst", "adoc"])
            && (among(stem, &["readme", "license", "licence", "changelog"])
                || stem.starts_with("LICENSE-")))
}

/// Whether the file is source code, by its ending. One that no boundary has deserves a warning.
pub fn is_code(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let Some((_, extension)) = path.rsplit_once('.') else {
        return false;
    };
    Language::of_path(&path).is_some()
        || matches!(
            extension,
            "go" | "c"
                | "cpp"
                | "cxx"
                | "cc"
                | "h"
                | "hpp"
                | "hxx"
                | "hh"
                | "cs"
                | "fs"
                | "vb"
                | "s"
                | "asm"
                | "vue"
                | "svelte"
        )
}
