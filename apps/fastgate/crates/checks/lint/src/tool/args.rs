//! A tool's command line in a mode: fastgate's own words first, the project's arguments next, and
//! last the words that must win over anything the project or its config says, such as Ruff's
//! `--no-fix` in a check, so a check never edits a file. The thread limit goes last too, so a tool
//! uses the cores it was given and no more. A unit whose arguments name one of the flags fastgate
//! keeps for itself is refused before its tool runs.

use fastgate_workspace::check::{Mode, Tool};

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
}
