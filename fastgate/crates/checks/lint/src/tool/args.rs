//! A tool's command line: fastgate's own words first, the project's arguments next, and
//! last the words that must win over anything the project or its config says, such as a
//! linter's no-fix flag in a check, so a check never edits a file. The thread limit goes last too, so a tool
//! uses the cores it was given and no more. A unit whose arguments name one of the flags fastgate
//! keeps for itself is refused before its tool runs.

use fastgate_workspace::check::{Mode, Tool};

/// What one run of a tool is given besides its paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argv {
    /// Before the project's arguments: the subcommand and the report's format.
    pub head: Vec<String>,
    /// After them, so they win: the words that keep it a check.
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
    /// The words for `tool`, limited to `threads`; `None` for a tool this build cannot run.
    pub fn new(tool: Tool, threads: usize) -> Option<Self> {
        if let Some(language) = crate::language::of(tool) {
            return Some(language.argv(tool, Mode::Check, threads));
        }
        let n = threads.max(1).to_string();
        let (head, tail) = crate::tools::command(tool)?;
        let (threads, env) = crate::tools::thread_limit(tool, &n);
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
