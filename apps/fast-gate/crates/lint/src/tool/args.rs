//! A tool's command line in a mode: fast-gate's own words first, the project's arguments next, and
//! last the words that must win over anything the project or its config says, such as Ruff's
//! `--no-fix` in a check, so a check never edits a file. The thread limit goes last too, so a tool
//! uses the cores it was given and no more.
//!
//! The flags that decide edits, the report's format, the exit code or the thread count are
//! fast-gate's alone, so a project's argument that names one is refused before the tool runs.

use super::{Mode, Tool};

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
        let (head, tail): (&[&str], &[&str]) = match (tool, mode) {
            (Tool::Ruff, Mode::Check) => (&["check", "--output-format", "json"], &["--no-fix"]),
            (Tool::Ruff, Mode::Fix) => (&["check", "--output-format", "json"], &["--fix"]),
            (Tool::Ruff, Mode::FixUnsafe) => (
                &["check", "--output-format", "json"],
                &["--fix", "--unsafe-fixes"],
            ),
            (Tool::Mypy, _) => (&["-O", "json"], &[]),
            (Tool::Oxlint, Mode::Check) => (&["-f", "json"], &[]),
            (Tool::Oxlint, Mode::Fix) => (&["-f", "json"], &["--fix"]),
            (Tool::Oxlint, Mode::FixUnsafe) => (&["-f", "json"], &["--fix", "--fix-suggestions"]),
            (Tool::Oxfmt, Mode::Check) => (&[], &["--check"]),
            (Tool::Oxfmt, _) => (&[], &["--write"]),
            (Tool::Tsc, _) => (&["--pretty", "false"], &["--noEmit"]),
        };
        let (threads, env) = match tool {
            Tool::Oxlint | Tool::Oxfmt => (vec!["--threads".to_owned(), n], Vec::new()),
            Tool::Tsc => (vec!["--checkers".to_owned(), n], Vec::new()),
            // Ruff has no thread flag; its thread pool reads this variable.
            Tool::Ruff => (Vec::new(), vec![("RAYON_NUM_THREADS".to_owned(), n)]),
            Tool::Mypy => (Vec::new(), Vec::new()),
        };
        Some(Self {
            head: owned(head),
            tail: owned(tail),
            threads,
            env,
        })
    }

    /// Every word of a run over `paths`, after the launcher.
    pub fn words(&self, project: &[String], paths: &[String]) -> Vec<String> {
        let mut w = self.key_words(project);
        w.extend(self.threads.iter().cloned());
        w.extend(paths.iter().cloned());
        w
    }

    /// The words that can change a finding, for a cache key: all but the thread limit and paths.
    pub fn key_words(&self, project: &[String]) -> Vec<String> {
        let mut w = self.head.clone();
        w.extend(project.iter().cloned());
        w.extend(self.tail.iter().cloned());
        w
    }
}

// The long flags each tool keeps for fast-gate, because they change what it writes, where its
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
    "--quiet",
    "--silent",
];
const RUFF_SHORT: &[char] = &['w', 'o', 'e', 'q', 's'];
const MYPY_LONG: &[&str] = &["--output", "--install-types"];
const MYPY_SHORT: &[char] = &['O'];
const OXLINT_LONG: &[&str] = &[
    "--fix",
    "--fix-suggestions",
    "--fix-dangerously",
    "--format",
    "--threads",
    "--quiet",
    "--silent",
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
    "--build",
    "--watch",
    "--pretty",
    "--listFiles",
    "--listFilesOnly",
    "--checkers",
    "--singleThreaded",
    "--init",
    "--showConfig",
    "--version",
    "--help",
];
const TSC_SHORT: &[char] = &['b', 'w', 'v', 'h'];

/// The long flags each tool keeps for fast-gate, and its short ones as single letters.
fn reserved(tool: Tool) -> (&'static [&'static str], &'static [char]) {
    match tool {
        Tool::Ruff => (RUFF_LONG, RUFF_SHORT),
        Tool::Mypy => (MYPY_LONG, MYPY_SHORT),
        Tool::Oxlint => (OXLINT_LONG, OXLINT_SHORT),
        Tool::Oxfmt => (OXFMT_LONG, OXFMT_SHORT),
        Tool::Tsc => (TSC_LONG, TSC_SHORT),
    }
}

/// Why one of the project's `args` is refused, or `None` when none is fast-gate's.
pub fn refused(tool: Tool, args: &[String]) -> Option<String> {
    let (long, short) = reserved(tool);
    let hit = args.iter().find(|a| {
        let name = a.split('=').next().unwrap_or(a);
        let short_flag = a.starts_with('-') && !a.starts_with("--");
        long.contains(&name)
            || (short_flag && a[1..].chars().next().is_some_and(|c| short.contains(&c)))
    })?;
    Some(format!(
        "the argument `{hit}` decides edits, the report, the exit code or the threads, which fast-gate sets for {}",
        tool.name()
    ))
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
                "--line-length",
                "90",
                "--no-fix",
                "pkg"
            ])
        );
        assert_eq!(a.env, [("RAYON_NUM_THREADS".to_owned(), "3".to_owned())]);
        let t = Argv::new(Tool::Tsc, Mode::Check, 2).expect("tsc checks");
        assert_eq!(
            t.words(&[], &[]),
            s(&["--pretty", "false", "--noEmit", "--checkers", "2"])
        );
        assert_eq!(t.key_words(&[]), s(&["--pretty", "false", "--noEmit"]));
        assert!(Argv::new(Tool::Mypy, Mode::Fix, 1).is_none());
    }

    #[test]
    fn a_flag_fast_gate_sets_is_refused_in_any_spelling() {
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
        assert!(refused(Tool::Tsc, &s(&["-p", "tsconfig.app.json"])).is_none());
        assert!(refused(Tool::Oxlint, &s(&["--max-warnings=0"])).is_none());
    }
}
