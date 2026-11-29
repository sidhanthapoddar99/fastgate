//! The tools fast-gate runs, and what it knows about each: whether its rules read one file at a time,
//! which files it reads, which config files change its findings, and how it is told what to do.
//!
//! fast-gate never checks code itself: each tool is the project's own, at the version the unit
//! pins, and fast-gate only chooses files, caches results and reads the report.

use serde::Serialize;

/// One tool fast-gate knows how to run and read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tool {
    /// `ruff check`: Python lint, a JSON report.
    Ruff,
    /// `mypy`: Python types over the whole unit, one JSON object per line.
    Mypy,
    /// `oxlint`: JavaScript and TypeScript lint, a JSON report.
    Oxlint,
    /// `oxfmt`: JavaScript and TypeScript formatting; `--list-different` names each file it would
    /// change.
    Oxfmt,
    /// `tsc --noEmit`: TypeScript types over the whole project its `tsconfig.json` names.
    Tsc,
}

/// What a tool is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Report, change nothing. The gate's mode.
    Check,
    /// Apply the tool's safe fixes, or format.
    Fix,
    /// Apply every fix, including those that may change the program's meaning.
    FixUnsafe,
}

/// How much of a unit one finding depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    /// Each file's findings depend only on that file and the config, so a file whose content is
    /// unchanged keeps its cached result, and only changed files are given to the tool.
    File,
    /// Findings depend on other files, such as a type imported from another module, so the tool
    /// checks the whole unit every time and keeps its own incremental state.
    Unit,
}

impl Tool {
    pub const ALL: [Tool; 5] = [Self::Ruff, Self::Mypy, Self::Oxlint, Self::Oxfmt, Self::Tsc];

    /// The name a unit's `runner` uses.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ruff => "ruff",
            Self::Mypy => "mypy",
            Self::Oxlint => "oxlint",
            Self::Oxfmt => "oxfmt",
            Self::Tsc => "tsc",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    pub const fn scope(self) -> Scope {
        match self {
            Self::Ruff | Self::Oxlint | Self::Oxfmt => Scope::File,
            Self::Mypy | Self::Tsc => Scope::Unit,
        }
    }

    /// Whether the tool formats rather than lints: its finding is "this file would change".
    pub const fn formats(self) -> bool {
        matches!(self, Self::Oxfmt)
    }

    /// The file extensions the tool reads when it walks a folder, so fast-gate lists the same files.
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Ruff | Self::Mypy => &["py", "pyi", "ipynb"],
            Self::Oxlint => &[
                "js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "vue", "astro", "svelte",
            ],
            Self::Oxfmt => &["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"],
            Self::Tsc => &["ts", "tsx", "mts", "cts", "d.ts"],
        }
    }

    /// The names of the files that change the tool's findings: its config files, and the ignore
    /// files that decide whether a file is checked at all. fast-gate keys a cached result on every
    /// one of them in the unit's folders and above it, up to the project root.
    pub const fn config_names(self) -> &'static [&'static str] {
        match self {
            Self::Ruff | Self::Mypy => &[
                "pyproject.toml",
                "ruff.toml",
                ".ruff.toml",
                "mypy.ini",
                ".mypy.ini",
                "setup.cfg",
                ".gitignore",
            ],
            Self::Oxlint => &[
                ".oxlintrc.json",
                "oxlint.config.ts",
                ".gitignore",
                ".eslintignore",
                "package.json",
                "tsconfig.json",
            ],
            Self::Oxfmt => &[
                ".oxfmtrc.json",
                ".oxfmtrc.jsonc",
                ".editorconfig",
                ".prettierignore",
                ".gitignore",
            ],
            Self::Tsc => &["tsconfig.json", "package.json"],
        }
    }

    /// A word in a config file that pulls in another file fast-gate cannot follow, such as a shared
    /// config. A unit whose config holds one is not cached, because its inputs are not all known.
    pub const fn config_reach_words(self) -> &'static [&'static str] {
        match self {
            Self::Ruff | Self::Mypy => &["extend"],
            Self::Oxlint => &["extends", "jsPlugins"],
            Self::Oxfmt => &["extends", "plugins"],
            Self::Tsc => &[],
        }
    }

    /// The arguments after the launcher, before the files, for `mode`. `None` when the tool has
    /// nothing to do in that mode, such as a typechecker asked to fix.
    pub fn arguments(self, mode: Mode, threads: usize) -> Option<Vec<String>> {
        let threads = threads.max(1).to_string();
        let words: Vec<&str> = match (self, mode) {
            (Self::Ruff, Mode::Check) => {
                vec!["check", "--output-format", "json", "--force-exclude"]
            }
            (Self::Ruff, Mode::Fix) => vec![
                "check",
                "--fix",
                "--output-format",
                "json",
                "--force-exclude",
            ],
            (Self::Ruff, Mode::FixUnsafe) => vec![
                "check",
                "--fix",
                "--unsafe-fixes",
                "--output-format",
                "json",
                "--force-exclude",
            ],
            (Self::Mypy, Mode::Check) => vec!["-O", "json"],
            (Self::Oxlint, Mode::Check) => vec!["-f", "json", "--threads", &threads],
            (Self::Oxlint, Mode::Fix) => vec!["-f", "json", "--fix", "--threads", &threads],
            (Self::Oxlint, Mode::FixUnsafe) => {
                vec![
                    "-f",
                    "json",
                    "--fix",
                    "--fix-suggestions",
                    "--threads",
                    &threads,
                ]
            }
            (Self::Oxfmt, Mode::Check) => vec!["--list-different", "--threads", &threads],
            (Self::Oxfmt, Mode::Fix | Mode::FixUnsafe) => vec!["--threads", &threads],
            (Self::Tsc, Mode::Check) => vec!["--noEmit", "--pretty", "false"],
            (Self::Mypy | Self::Tsc, Mode::Fix | Mode::FixUnsafe) => return None,
        };
        Some(words.into_iter().map(str::to_owned).collect())
    }

    /// Whether the tool is given the unit's files, or finds its own from its config.
    pub const fn takes_files(self) -> bool {
        !matches!(self, Self::Tsc)
    }

    /// How many cores one run of the tool uses: those its thread flag allows, or all of them for a
    /// tool with no flag, or one for a tool that runs on one thread.
    pub const fn cores(self, threads: usize) -> usize {
        match self {
            Self::Oxlint | Self::Oxfmt => threads,
            // Ruff documents no thread limit and uses every core.
            Self::Ruff => usize::MAX,
            // mypy without `-n` and tsc 7 at its default four checkers.
            Self::Mypy => 1,
            Self::Tsc => 4,
        }
    }
}

/// The version a tool prints for `--version`: the first word that starts with a digit and holds a
/// dot, without a leading `v`, such as `1.95.0` from `Version: 1.95.0`.
pub fn version_in(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')')
        .map(|w| w.strip_prefix('v').unwrap_or(w))
        .find(|w| w.starts_with(|c: char| c.is_ascii_digit()) && w.contains('.'))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tool_prints_its_version_its_own_way() {
        assert_eq!(version_in("ruff 0.17.6\n").as_deref(), Some("0.17.6"));
        assert_eq!(
            version_in("mypy 2.4.1 (compiled: yes)\n").as_deref(),
            Some("2.4.1")
        );
        assert_eq!(version_in("Version: 1.95.0\n").as_deref(), Some("1.95.0"));
        assert_eq!(version_in("Version 7.0.2\n").as_deref(), Some("7.0.2"));
        assert_eq!(version_in("tool v3.1.0").as_deref(), Some("3.1.0"));
        assert_eq!(version_in("no version here"), None);
    }

    #[test]
    fn names_round_trip_and_typecheckers_never_fix() {
        for t in Tool::ALL {
            assert_eq!(Tool::from_name(t.name()), Some(t));
            assert!(t.arguments(Mode::Check, 4).is_some(), "{t:?}");
        }
        assert!(Tool::Mypy.arguments(Mode::Fix, 4).is_none());
        assert!(Tool::Tsc.arguments(Mode::FixUnsafe, 4).is_none());
    }
}
