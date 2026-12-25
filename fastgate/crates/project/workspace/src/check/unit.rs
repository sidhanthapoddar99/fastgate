//! One lint, format or typecheck unit: one tool, run in one folder over some of its files.

use super::paths::{entries, normalize};
use super::tool::Tool;
use std::path::PathBuf;

/// Clippy scope options resolved from `[rust]`, `[rust.lint]` or `[rust.typecheck]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClippyOptions {
    /// Pass `--all-targets` to `cargo clippy`. Defaults to `true`.
    pub all_targets: bool,
    /// Pass `--no-deps` to `cargo clippy`. Defaults to `true`.
    pub no_deps: bool,
}

impl Default for ClippyOptions {
    fn default() -> Self {
        Self {
            all_targets: true,
            no_deps: true,
        }
    }
}

/// What one unit runs. The config builds it from a target whose runner is a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// The target's name.
    pub name: String,
    pub tool: Tool,
    /// The folder the tool runs in, relative to the project root with `/` between folders, or empty
    /// for the root itself. The tool finds its config from here, as when a person runs it here.
    pub root: String,
    /// What the tool checks, relative to `root`: folders, files, or globs such as
    /// `apps/web/**/*.{ts,tsx}`. Empty means the whole of `root`. A typechecker that reads its
    /// own project file, such as `tsc`, takes none.
    pub paths: Vec<String>,
    /// A wrapper prefix such as `["uv", "run"]`. Empty runs the tool directly.
    pub launcher: Vec<String>,
    /// Optional path to the named tool, for example `".venv/bin/ruff"` from the unit root.
    pub executable: Option<String>,
    /// The version the unit accepts, exactly as the tool prints it. Empty takes any: its program
    /// counts for the pass either way.
    pub version: String,
    /// Optional TypeScript project file relative to the unit's root.
    pub project_file: Option<String>,
    /// Options for tools with per-file coverage.
    pub args: Vec<String>,
    /// Clippy scope flags (`--all-targets`, `--no-deps`); default for non-Clippy tools.
    pub clippy: ClippyOptions,
    /// Whether a tool that keeps state between runs (mypy, `bun check`) uses it, in fastgate's
    /// home. A pass checked with it is keyed apart from one checked without.
    pub incremental: bool,
}

/// A configuration error in a field shared by the loader and the engine.
#[derive(Debug, PartialEq, Eq)]
pub struct Invalid {
    pub key: &'static str,
    pub reason: String,
}

impl Unit {
    /// Whether these units invoke the same native check, apart from their reporting names.
    pub fn same_invocation(&self, other: &Self) -> bool {
        self.same_target(other)
            && self.clippy == other.clippy
            && self.incremental == other.incremental
    }

    /// Whether these units target the same tool, root, paths, version and arguments, ignoring
    /// Clippy scope options (`all-targets`, `no-deps`) and mypy's cache.
    pub fn same_target(&self, other: &Self) -> bool {
        let Self {
            name: _,
            tool,
            root,
            paths,
            launcher,
            executable,
            version,
            project_file,
            args,
            clippy: _,
            incremental: _,
        } = self;
        *tool == other.tool
            && *root == other.root
            && *paths == other.paths
            && *launcher == other.launcher
            && *executable == other.executable
            && *version == other.version
            && *project_file == other.project_file
            && *args == other.args
    }

    /// Validate the invocation words before any tool can start.
    pub fn validate(&self) -> Vec<Invalid> {
        use super::tool::{is_version, refused_launcher, refused_unit_args};
        use std::path::Path;

        let mut invalid = Vec::new();
        let mut record = |key, result: Result<(), String>| {
            if let Err(reason) = result {
                invalid.push(Invalid { key, reason });
            }
        };
        let fail = |why: Option<String>| why.map_or(Ok(()), Err);
        record("root", normalize(&self.root).map(drop));
        record("paths", entries(self).map(drop));
        record(
            "launcher",
            fail(refused_launcher(self.tool, &self.launcher)),
        );
        record("args", fail(refused_unit_args(self.tool, &self.args)));
        record(
            "version",
            fail(
                (!self.version.is_empty() && !is_version(&self.version))
                    .then(|| "expected an exact tool version".into()),
            ),
        );
        if let Some(file) = &self.project_file {
            let file = normalize(file);
            record(
                "project-file",
                match file {
                    Ok(file) if self.tool.checks_typescript() && !file.is_empty() => Ok(()),
                    _ => Err(
                        "project-file must name a TypeScript config file relative to the unit root"
                            .into(),
                    ),
                },
            );
        }
        if self.tool.rust() {
            record(
                "launcher",
                fail(
                    (!self.launcher.is_empty())
                        .then(|| "the pinned Rust toolchain supplies the launcher".into()),
                ),
            );
            record(
                "executable",
                fail(
                    self.executable
                        .as_ref()
                        .map(|_| "the pinned Rust toolchain supplies the executable".into()),
                ),
            );
        } else if let Some(path) = &self.executable {
            record(
                "executable",
                fail(
                    (path.starts_with('-')
                        || Path::new(path)
                            .file_name()
                            .is_none_or(|name| name != self.tool.executable()))
                    .then(|| "executable path must end with the tool name".into()),
                ),
            );
        }
        invalid
    }

    /// The folder the tool runs in, absolute.
    pub fn cwd(&self, project_root: &std::path::Path) -> PathBuf {
        if self.root.is_empty() {
            project_root.to_path_buf()
        } else {
            project_root.join(&self.root)
        }
    }

    /// A project-root path as the tool sees it from `root`, or `None` when it is outside `root`.
    pub fn from_root<'a>(&self, path: &'a str) -> Option<&'a str> {
        if self.root.is_empty() {
            return Some(path);
        }
        path.strip_prefix(self.root.as_str())?.strip_prefix('/')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(root: &str) -> Unit {
        Unit {
            name: "u".into(),
            tool: Tool::Ruff,
            root: root.into(),
            paths: vec![],
            launcher: vec![],
            executable: None,
            version: "1".into(),
            project_file: None,
            args: vec![],
            clippy: ClippyOptions::default(),
            incremental: false,
        }
    }

    #[test]
    fn a_project_path_is_seen_from_the_units_root() {
        assert_eq!(unit("").from_root("a/b.py"), Some("a/b.py"));
        assert_eq!(unit("apps/api").from_root("apps/api/x.py"), Some("x.py"));
        assert_eq!(unit("apps/api").from_root("apps/api2/x.py"), None);
        assert_eq!(unit("apps/api").from_root("apps/x.py"), None);
        let p = std::path::Path::new("/p");
        assert_eq!(unit("").cwd(p), p);
        assert_eq!(unit("a/b").cwd(p), p.join("a/b"));
    }
}
