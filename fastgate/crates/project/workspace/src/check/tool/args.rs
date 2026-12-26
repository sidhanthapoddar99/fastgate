//! The flags each tool keeps for fastgate, because they decide edits, the report's format, the
//! exit code or the thread count, so a project's argument that names one is refused before the
//! tool runs, and the shape a unit's own arguments and launcher must have.

use super::Tool;
use std::path::Path;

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
        Tool::Tsc | Tool::BunCheck => (TSC_LONG, TSC_SHORT),
    }
}

/// Ruff can exit cleanly with a warning when it cannot read a file. An explicit ignore of
/// E902 defeats the rule added to every check, even when it comes before the selection.
fn ignores_unreadable(args: &[String]) -> bool {
    args.iter().enumerate().any(|(index, word)| {
        let (flag, inline) = word
            .split_once('=')
            .map_or((word.as_str(), None), |(k, v)| (k, Some(v)));
        let per_file = match flag {
            "--ignore" | "--extend-ignore" => false,
            "--per-file-ignores" | "--extend-per-file-ignores" => true,
            _ => return false,
        };
        let value = inline.or_else(|| args.get(index + 1).map(String::as_str));
        value.is_some_and(|value| {
            value.split(',').any(|item| {
                let code = if per_file {
                    item.rsplit_once(':').map_or(item, |(_, code)| code)
                } else {
                    item
                };
                code.trim().eq_ignore_ascii_case("E902")
            })
        })
    })
}

/// Why one of the project's `args` is refused, or `None` when none is fastgate's.
pub fn refused(tool: Tool, args: &[String]) -> Option<String> {
    if tool == Tool::Ruff && ignores_unreadable(args) {
        return Some("leave E902 enabled so Ruff reports files it cannot read".into());
    }
    let (long, short) = reserved(tool);
    args.iter().any(|a| {
        let name = a.split('=').next().unwrap_or(a);
        let short_flag = a.starts_with('-') && !a.starts_with("--");
        let long_flag = long.iter().any(|flag| flag.eq_ignore_ascii_case(name));
        let output = name.to_ascii_lowercase().starts_with("--output");
        // mypy uses argparse, which can accept unambiguous abbreviations of long arguments.
        let mypy_reserved = tool == Tool::Mypy && name.len() > 2
            && long.iter().chain(MYPY_REPORTS).any(|flag| flag.starts_with(name));
        long_flag || output || mypy_reserved || a == "--" || tool.checks_typescript() && a.starts_with('@')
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
        matches!(tool, Tool::Mypy | Tool::Ty | Tool::Tsc | Tool::BunCheck)
            .then(|| "launcher has arguments that are not known wrapper options".into())
    })
}

/// Checks the unit's option list separately from its launcher and generated operands.
pub fn refused_unit_args(tool: Tool, args: &[String]) -> Option<String> {
    if tool.rust() {
        return rust_args(tool, args);
    }
    if matches!(tool, Tool::Mypy | Tool::Ty | Tool::Tsc | Tool::BunCheck) && !args.is_empty() {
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
                || ["--package=", "--features=", "--target="]
                    .iter()
                    .any(|prefix| {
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
        Tool::Mypy | Tool::Ty | Tool::Tsc | Tool::BunCheck | Tool::Clippy | Tool::Rustfmt => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn a_flag_fastgate_sets_is_refused_in_any_spelling() {
        assert!(refused(Tool::Ruff, &s(&["--fix"])).is_some());
        assert!(refused(Tool::Ruff, &s(&["--output-format=text"])).is_some());
        assert!(refused(Tool::Ruff, &s(&["-e"])).is_some());
        assert!(refused(Tool::Oxlint, &s(&["-fjson"])).is_some());
        assert!(refused(Tool::Oxlint, &s(&["--suppress-all"])).is_some());
        assert!(refused(Tool::Oxlint, &s(&["--prune-suppressions"])).is_some());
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

    #[test]
    fn ruff_cannot_ignore_unreadable_files() {
        for args in [
            &["--ignore", "E902"][..],
            &["--ignore=F401,E902"],
            &["--extend-ignore", "E902,F401"],
            &["--per-file-ignores", "src/*.py:E902"],
            &["--extend-per-file-ignores=*.py:E902"],
        ] {
            let why = refused_unit_args(Tool::Ruff, &s(args));
            assert!(why.is_some_and(|text| text.contains("E902")), "{args:?}");
        }
        for args in [
            &["--ignore", "F401,E501"][..],
            &["--select=E902"],
            &["--per-file-ignores=E902.py:F401"],
        ] {
            assert_eq!(refused_unit_args(Tool::Ruff, &s(args)), None, "{args:?}");
        }
    }

    /// That mode skips the lint rules, so its count of checked files proves no lint ran.
    #[test]
    fn a_lint_may_not_check_only_the_types() {
        for word in ["--type-check-only", "--Type-Check-Only"] {
            let why = refused_unit_args(Tool::Oxlint, &s(&[word]));
            assert!(why.is_some_and(|why| why.contains("--type-check-only")));
        }
        assert_eq!(
            refused_unit_args(Tool::Oxlint, &s(&["--max-warnings=0"])),
            None
        );
    }
}
