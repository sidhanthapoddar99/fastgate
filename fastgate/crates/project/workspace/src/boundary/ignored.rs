//! The common ignore list for boundary selection, cache walks and warnings.

use crate::config::keys::boundaries::Docs;

/// A declaration can force any of these paths back into its boundary. Keep source folders
/// that share a name with a build tool's output, such as Rust's `src/bin`.
pub fn default_ignored(path: &str) -> bool {
    builtin_ignored(path, Docs::Exclude)
}

/// The built-in list as a boundary with this `docs` setting applies it: `include` lifts only the
/// doc rule, so a README inside `target/` stays out.
pub(super) fn builtin_ignored(path: &str, docs: Docs) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    ignored_tree(path, docs)
        || matches!(
            name,
            ".DS_Store" | "Thumbs.db" | ".coverage" | "coverage.xml" | "lcov.info"
        )
        || name.ends_with(".log")
        || name.ends_with(".pyc")
        || name.ends_with(".pyo")
        || name.ends_with(".tsbuildinfo")
        || (docs == Docs::Exclude && doc_name(name))
}

pub(super) fn ignored_tree(path: &str, docs: Docs) -> bool {
    let mut parent = "";
    for piece in path.split('/') {
        if ignored_folder(parent, piece) || (docs == Docs::Exclude && doc_folder(piece)) {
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

/// A folder whose files are all documentation.
fn doc_folder(name: &str) -> bool {
    name.eq_ignore_ascii_case("docs")
}

/// Common documentation files. A name such as `license.ts` is still source.
pub fn is_doc(path: &str) -> bool {
    let mut parts = path.rsplit('/');
    let name = parts.next().unwrap_or_default();
    if parts.any(doc_folder) {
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
