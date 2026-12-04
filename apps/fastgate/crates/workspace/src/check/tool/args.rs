//! A tool's command line in a mode: fastgate's own words first, the project's arguments next, and
//! last the words that must win over anything the project or its config says, such as Ruff's
//! `--no-fix` in a check, so a check never edits a file. The thread limit goes last too, so a tool
//! uses the cores it was given and no more.
//!
//! The flags that decide edits, the report's format, the exit code or the thread count are
//! fastgate's alone, so a project's argument that names one is refused before the tool runs.

use super::{Mode, Tool};
use std::path::Path;

/// What one run of a tool is given besides its paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argv {
    /// Before the project's arguments: the subcommand and the report's format.
    pub head: Vec<String>,
    /// After them, so they win: the mode's own words.
    pub tail: Vec<String>,
    /// After `tail`: the thread limit, which changes no finding.
    pub threads: Vec<String>,
    /// Variables set for the process, such as a thread limit a tool reads from its environment.
    pub env: Vec<(String, String)>,
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

impl Argv {
    /// The words for `tool` in `mode`, limited to `threads`. `None` when the tool has nothing to do
    /// in that mode.
    pub fn new(tool: Tool, mode: Mode, threads: usize) -> Option<Self> {
        if !tool.applies(mode) {
            return None;
        }
        let n = threads.max(1).to_string();
        let (head, tail) = command(tool, mode);
        let (threads, env) = match tool {
            Tool::Oxlint | Tool::Oxfmt => (vec!["--threads".to_owned(), n], Vec::new()),
            Tool::Tsc => (vec!["--checkers".to_owned(), n], Vec::new()),
            // Ruff has no thread flag; its thread pool reads this variable.
            Tool::Ruff => (Vec::new(), vec![("RAYON_NUM_THREADS".to_owned(), n)]),
            Tool::Mypy | Tool::Rustfmt => (Vec::new(), Vec::new()),
            Tool::Clippy => (
                vec!["-j".to_owned(), n],
                vec![("CARGO_BUILD_WARNINGS".to_owned(), "deny".to_owned())],
            ),
            Tool::Ty => (Vec::new(), vec![("TY_MAX_PARALLELISM".to_owned(), n)]),
        };
        Some(Self {
            head: owned(head),
            tail: owned(tail),
            threads,
            env,
        })
    }

    /// Every word of a run over `paths`, after the tool name.
    pub fn words(&self, project: &[String], paths: &[String]) -> Vec<String> {
        let mut w = self.head.clone();
        w.extend(project.iter().cloned());
        w.extend(self.tail.iter().cloned());
        w.extend(self.threads.iter().cloned());
        w.extend(paths.iter().cloned());
        w
    }
}

#[cfg(unix)]
const MYPY_NULL_CACHE: &str = "--cache-dir=/dev/null";
#[cfg(windows)]
const MYPY_NULL_CACHE: &str = "--cache-dir=NUL";

fn command(tool: Tool, mode: Mode) -> (&'static [&'static str], &'static [&'static str]) {
    match (tool, mode) {
        (Tool::Ruff, Mode::Check) => (
            &["check", "--output-format", "json", "--verbose"],
            &["--no-fix", "--no-fix-only", "--no-cache", "--force-exclude"],
        ),
        (Tool::Ruff, Mode::Fix) => (
            &["check", "--output-format", "json", "--verbose"],
            &[
                "--fix",
                "--no-unsafe-fixes",
                "--no-fix-only",
                "--force-exclude",
                "--no-cache",
            ],
        ),
        (Tool::Ruff, Mode::FixUnsafe) => (
            &["check", "--output-format", "json", "--verbose"],
            &[
                "--fix",
                "--unsafe-fixes",
                "--no-fix-only",
                "--force-exclude",
                "--no-cache",
            ],
        ),
        (Tool::Ty, _) => (
            &[
                "check",
                "--output-format",
                "sarif",
                "--no-progress",
                "--color",
                "never",
                "-vv",
            ],
            &["--error-on-warning"],
        ),
        (Tool::Mypy, _) => (
            &["-O", "json", "-v"],
            &["--no-incremental", MYPY_NULL_CACHE, "--junit-xml="],
        ),
        (Tool::Oxlint, Mode::Check) => (&["-f", "json"], &[]),
        (Tool::Oxlint, Mode::Fix) => (&["-f", "json"], &["--fix"]),
        (Tool::Oxlint, Mode::FixUnsafe) => (&["-f", "json"], &["--fix", "--fix-suggestions"]),
        (Tool::Oxfmt, Mode::Check) => (&[], &["--check"]),
        (Tool::Oxfmt, _) => (&[], &["--write"]),
        (Tool::Rustfmt, _) => (
            &["--check", "--files-with-diff", "--color", "never"],
            &["--config", "skip_children=true"],
        ),
        (Tool::Clippy, _) => (
            &[
                "clippy",
                "--locked",
                "--all-targets",
                "--no-deps",
                "--message-format=json",
            ],
            &[],
        ),
        (Tool::Tsc, _) => (
            &["--pretty", "false"],
            &[
                "--noEmit",
                "--incremental",
                "false",
                "--noCheck",
                "false",
                "--listFiles",
            ],
        ),
    }
}

// The long flags each tool keeps for fastgate, because they change what it writes, where its
// report goes or whether it exits by its findings, and its short ones as single letters.
const RUFF_LONG: &[&str] = &[
    "--fix",
    "--no-fix",
    "--unsafe-fixes",
    "--no-unsafe-fixes",
    "--fix-only",
    "--no-fix-only",
    "--diff",
    "--watch",
    "--output-format",
    "--output-file",
    "--exit-zero",
    "--exit-non-zero-on-fix",
    "--show-files",
    "--show-settings",
    "--statistics",
    "--add-noqa",
    "--add-ignore",
    "--cache-dir",
    "--stdin-filename",
    "--quiet",
    "--silent",
    "--verbose",
];
const RUFF_SHORT: &[char] = &['w', 'o', 'e', 'q', 's', 'v'];
const MYPY_LONG: &[&str] = &[
    "--install-types",
    "--config-file",
    "--junit-xml",
    "--cache-dir",
    "--cache-map",
    "--timing-stats",
    "--line-checking-stats",
    "--dump-graph",
    "--shadow-file",
    "--find-occurrences",
    "--verbose",
    "--scripts-are-modules",
    "--command",
    "--module",
    "--package",
];
const MYPY_REPORTS: &[&str] = &[
    "--linecount-report",
    "--any-exprs-report",
    "--linecoverage-report",
    "--memory-xml-report",
    "--cobertura-xml-report",
    "--xml-report",
    "--xslt-html-report",
    "--xslt-txt-report",
    "--html-report",
    "--txt-report",
    "--lineprecision-report",
];
const MYPY_SHORT: &[char] = &['O', 'c', 'm', 'p', 'v'];
const OXLINT_LONG: &[&str] = &[
    "--suppress-all",
    "--prune-suppressions",
    "--fix",
    "--fix-suggestions",
    "--fix-dangerously",
    "--format",
    "--threads",
    "--quiet",
    "--silent",
    "--verbose",
    "--debug",
    "--print-config",
    "--init",
    "--rules",
    "--lsp",
];
const OXLINT_SHORT: &[char] = &['f'];
const OXFMT_LONG: &[&str] = &[
    "--write",
    "--check",
    "--list-different",
    "--threads",
    "--init",
    "--migrate",
    "--lsp",
    "--stdin-filepath",
];
const OXFMT_SHORT: &[char] = &[];
const TSC_LONG: &[&str] = &[
    "--noEmit",
    "--noCheck",
    "--incremental",
    "--tsBuildInfoFile",
    "--generateTrace",
    "--generateCpuProfile",
    "--out",
    "--outFile",
    "--outDir",
    "--build",
    "--watch",
    "--pretty",
    "--listFiles",
    "--listFilesOnly",
    "--checkers",
    "--project",
    "--singleThreaded",
    "--init",
    "--showConfig",
    "--version",
    "--help",
];
const TY_LONG: &[&str] = &[
    "--fix",
    "--add-ignore",
    "--baseline",
    "--update-baseline",
    "--watch",
    "--config",
    "--config-file",
    "--project",
    "--exit-zero",
    "--exit-zero-on-warning",
    "--error-on-warning",
    "--verbose",
    "--quiet",
    "--help",
    "--version",
];
const TY_SHORT: &[char] = &['c', 'W', 'v', 'q', 'h', 'V'];

const TSC_SHORT: &[char] = &['b', 'w', 'v', 'h', 'p'];

/// The long flags each tool keeps for fastgate, and its short ones as single letters.
fn reserved(tool: Tool) -> (&'static [&'static str], &'static [char]) {
    match tool {
        Tool::Ruff => (RUFF_LONG, RUFF_SHORT),
        Tool::Mypy => (MYPY_LONG, MYPY_SHORT),
        Tool::Ty => (TY_LONG, TY_SHORT),
        Tool::Clippy | Tool::Rustfmt => (&[], &[]),
        Tool::Oxlint => (OXLINT_LONG, OXLINT_SHORT),
        Tool::Oxfmt => (OXFMT_LONG, OXFMT_SHORT),
        Tool::Tsc => (TSC_LONG, TSC_SHORT),
    }
}

/// Why one of the project's `args` is refused, or `None` when none is fastgate's.
pub fn refused(tool: Tool, args: &[String]) -> Option<String> {
    let (long, short) = reserved(tool);
    args.iter().any(|a| {
        let name = a.split('=').next().unwrap_or(a);
        let short_flag = a.starts_with('-') && !a.starts_with("--");
        let long_flag = long.iter().any(|flag| flag.eq_ignore_ascii_case(name));
        let output = name.to_ascii_lowercase().starts_with("--output");
        // mypy uses argparse, which can accept unambiguous abbreviations of long arguments.
        let mypy_reserved = tool == Tool::Mypy && name.len() > 2
            && long.iter().chain(MYPY_REPORTS).any(|flag| flag.starts_with(name));
        long_flag || output || mypy_reserved || a == "--" || tool == Tool::Tsc && a.starts_with('@')
            || (short_flag && a[1..].chars().next().is_some_and(|c| short.contains(&c)))
    }).then(|| format!(
        "an argument controls edits, reporting, exit or threads, which fastgate sets for {}",
        tool.name()
    ))
}

/// Check that the launcher ends before the tool fastgate appends.
pub(in crate::check) fn refused_launcher(tool: Tool, launcher: &[String]) -> Option<String> {
    let (program, words) = launcher.split_first()?;
    if launcher.iter().any(|word| {
        Path::new(word)
            .file_name()
            .is_some_and(|n| n == tool.name())
    }) {
        return Some("launcher must end before the tool name".into());
    }
    if words.is_empty() {
        return None;
    }
    let prefix: Vec<_> = words.iter().map(String::as_str).collect();
    let wrapper = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str());
    if matches!(
        (wrapper, prefix.as_slice()),
        (Some("uv"), ["run"]) | (Some("bun"), ["run"] | ["--bun"] | ["--bun", "run"])
    ) {
        return None;
    }
    refused(tool, words).or_else(|| {
        matches!(tool, Tool::Mypy | Tool::Ty | Tool::Tsc)
            .then(|| "launcher has arguments that are not known wrapper options".into())
    })
}

/// Checks the unit's option list separately from its launcher and generated operands.
pub fn refused_unit_args(tool: Tool, args: &[String]) -> Option<String> {
    if tool.rust() {
        return rust_args(tool, args);
    }
    if matches!(tool, Tool::Mypy | Tool::Ty | Tool::Tsc) && !args.is_empty() {
        return Some(format!(
            "{} takes no args; use its config file",
            tool.name()
        ));
    }
    if let Some(reason) = refused(tool, args) {
        return Some(reason);
    }
    let lint_off = |a: &String| a.split('=').next() == Some("--type-check-only");
    if tool == Tool::Oxlint && args.iter().any(|a| lint_off(&a.to_ascii_lowercase())) {
        return Some("--type-check-only skips the lint rules a lint unit must run".into());
    }
    let mut words = args.iter().enumerate().peekable();
    while let Some((index, word)) = words.next() {
        if word == "-" || !word.starts_with('-') {
            return Some(format!(
                "args[{}] is a positional operand; put operands in paths",
                index + 1
            ));
        }
        if takes_separate_value(tool, word) {
            if !words
                .peek()
                .is_some_and(|(_, value)| !value.starts_with('-'))
            {
                return Some(format!("args[{}] needs an option value", index + 1));
            }
            words.next();
        }
    }
    None
}

fn rust_args(tool: Tool, args: &[String]) -> Option<String> {
    let supported = |arg: &String| match tool {
        Tool::Clippy => {
            matches!(arg.as_str(), "--all-features" | "--no-default-features")
                || ["--package=", "--features="].iter().any(|prefix| {
                    arg.strip_prefix(prefix).is_some_and(|value| {
                        !value.is_empty() && !value.starts_with('-') && !value.contains('*')
                    })
                })
        }
        Tool::Rustfmt => matches!(
            arg.as_str(),
            "--edition=2015" | "--edition=2018" | "--edition=2021" | "--edition=2024"
        ),
        _ => false,
    };
    args.iter()
        .find(|arg| !supported(arg))
        .map(|_| format!("unsupported {} option", tool.name()))
}

fn takes_separate_value(tool: Tool, flag: &str) -> bool {
    if flag.contains('=') {
        return false;
    }
    match tool {
        Tool::Ruff => matches!(
            flag,
            "--config"
                | "--line-length"
                | "--target-version"
                | "--select"
                | "--extend-select"
                | "--ignore"
                | "--extend-ignore"
                | "--exclude"
                | "--extend-exclude"
                | "--per-file-ignores"
                | "--extend-per-file-ignores"
        ),
        Tool::Oxlint => matches!(
            flag,
            "-c" | "--config"
                | "--ignore-path"
                | "--tsconfig"
                | "--max-warnings"
                | "-A"
                | "-D"
                | "-W"
                | "--allow"
                | "--deny"
                | "--warn"
        ),
        Tool::Oxfmt => matches!(flag, "-c" | "--config" | "--ignore-path"),
        Tool::Mypy | Tool::Ty | Tool::Tsc | Tool::Clippy | Tool::Rustfmt => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: &[&str]) -> Vec<String> {
        owned(words)
    }

    #[test]
    fn the_modes_own_words_and_the_thread_limit_come_after_the_projects() {
        let a = Argv::new(Tool::Ruff, Mode::Check, 3).expect("ruff checks");
        let w = a.words(&s(&["--line-length", "90"]), &s(&["pkg"]));
        assert_eq!(
            w,
            s(&[
                "check",
                "--output-format",
                "json",
                "--verbose",
                "--line-length",
                "90",
                "--no-fix",
                "--no-fix-only",
                "--no-cache",
                "--force-exclude",
                "pkg"
            ])
        );
        assert_eq!(a.env, [("RAYON_NUM_THREADS".to_owned(), "3".to_owned())]);
        let t = Argv::new(Tool::Tsc, Mode::Check, 2).expect("tsc checks");
        assert_eq!(
            t.words(&[], &[]),
            s(&[
                "--pretty",
                "false",
                "--noEmit",
                "--incremental",
                "false",
                "--noCheck",
                "false",
                "--listFiles",
                "--checkers",
                "2"
            ])
        );
        assert!(Argv::new(Tool::Mypy, Mode::Fix, 1).is_none());
    }

    #[test]
    fn a_flag_fastgate_sets_is_refused_in_any_spelling() {
        assert!(refused(Tool::Ruff, &s(&["--fix"])).is_some());
        assert!(refused(Tool::Ruff, &s(&["--output-format=text"])).is_some());
        assert!(refused(Tool::Ruff, &s(&["-e"])).is_some());
        assert!(refused(Tool::Oxlint, &s(&["-fjson"])).is_some());
        assert!(refused(Tool::Tsc, &s(&["-b"])).is_some());
        assert!(
            refused(
                Tool::Ruff,
                &s(&["--line-length", "90", "--config", "x.toml"])
            )
            .is_none()
        );
        assert!(refused(Tool::Tsc, &s(&["-p", "tsconfig.app.json"])).is_some());
        assert!(refused(Tool::Oxlint, &s(&["--max-warnings=0"])).is_none());
    }
}
