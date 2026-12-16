//! The common ignore list for boundary selection, cache walks and warnings.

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

/// Whether the built-in list leaves `path` out of a boundary. Git tracking is the project's own
/// statement that a file is source, so a tracked file is left out only when it is a doc; a file
/// Git does not track is left out by every name of the list.
pub fn default_ignored_as(path: &str, tracking: Tracking) -> bool {
    match tracking {
        Tracking::Tracked => is_doc(path),
        Tracking::Untracked => default_ignored(path),
    }
}

/// The whole list, as it applies to a file Git does not track. A declaration can force any of
/// these paths back into its boundary. Keep source folders that share a name with a build tool's
/// output, such as Rust's `src/bin`.
pub fn default_ignored(path: &str) -> bool {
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
        || doc_name(name)
}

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
        || name.eq_ignore_ascii_case("docs")
}

/// Common documentation files. A name such as `license.ts` is still source.
pub fn is_doc(path: &str) -> bool {
    let mut parts = path.rsplit('/');
    let name = parts.next().unwrap_or_default();
    if parts.any(|part| part.eq_ignore_ascii_case("docs")) {
        return true;
    }
    doc_name(name)
}

fn doc_name(name: &str) -> bool {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let among = |word: &str, set: &[&str]| set.iter().any(|base| word.eq_ignore_ascii_case(base));
    among(extension, &["md", "markdown", "mdown", "mkd"])
        || (among(extension, &["", "txt", "rst", "adoc"])
            && (among(stem, &["readme", "license", "licence", "changelog"])
                || stem.starts_with("LICENSE-")))
}

/// Source files for which an absent boundary deserves a warning.
pub fn is_code(path: &str) -> bool {
    let Some((_, extension)) = path.rsplit_once('.') else {
        return false;
    };
    !is_doc(path)
        && matches!(
            extension.to_ascii_lowercase().as_str(),
            "rs" | "go"
                | "py"
                | "pyi"
                | "js"
                | "jsx"
                | "mjs"
                | "cjs"
                | "ts"
                | "tsx"
                | "mts"
                | "cts"
                | "c"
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
