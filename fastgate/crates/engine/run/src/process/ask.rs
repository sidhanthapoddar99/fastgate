//! A short question to a target's own tool, such as its version or what it runs. A plain child of
//! this process answers it where one can, and else a child under the target's guard.

use super::{Binding, Launcher};
use crate::contract::RunCtx;
use crate::language::ToolQuery;
use crate::verdict_cache::{Probes, ask_tool};
use std::collections::BTreeMap;
use std::time::Duration;

/// What a tool said to a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// Its stdout, each line ended by one newline.
    pub printed: String,
    /// Its exit status; `None` when a signal or the time limit ended it.
    pub exit: Option<i32>,
}

impl RunCtx<'_> {
    /// Asks a tool, taking its answer from the target's lookup when the question and the whole
    /// environment are the same. The log keeps what it says under the guard.
    pub fn ask(&self, query: &ToolQuery) -> fastgate_diag::Result<Said> {
        let cap = self.target_cap();
        let plain = self
            .launcher
            .ask_with(query, Some(cap), self.probes.as_ref());
        let program = std::iter::once(&query.program);
        let argv: Vec<String> = program.chain(&query.args).cloned().collect();
        self.launcher.or_guarded(&argv, plain, cap, true)
    }

    /// What the target's lookup holds of a question, only when the question and the whole
    /// environment are the same. It starts nothing, so the caller handles a miss.
    pub fn ask_initial(&self, query: &ToolQuery) -> Option<String> {
        self.launcher.ask_with(query, None, self.probes.as_ref())
    }
}

impl Launcher {
    /// Asks `argv`. The log keeps only what it says on stderr under the guard, because an answer
    /// can be as long as a list of every test.
    pub fn ask(&self, argv: &[String], cap: Duration) -> fastgate_diag::Result<Said> {
        self.or_guarded(argv, self.ask_plainly(argv, cap), cap, false)
    }

    /// [`Self::ask`] for questions that rest on none of each other's answers, in order. Their plain
    /// children run side by side, and the guard takes the questions they leave one by one.
    pub fn ask_each(
        &self,
        asked: &[Vec<String>],
        cap: Duration,
    ) -> Vec<fastgate_diag::Result<Said>> {
        let plain: Vec<Option<String>> = std::thread::scope(|scope| {
            let asking: Vec<_> = asked
                .iter()
                .map(|argv| scope.spawn(move || self.ask_plainly(argv, cap)))
                .collect();
            let joined = asking.into_iter().map(|it| it.join().ok().flatten());
            joined.collect()
        });
        let answers = asked.iter().zip(plain);
        answers
            .map(|(argv, plain)| self.or_guarded(argv, plain, cap, false))
            .collect()
    }

    /// The answer of a plain child, or of one under the target's guard where there is none. That
    /// one gets none of the test's resources, so it sees what the plain child would. `logged` says
    /// whether the log keeps its stdout too.
    fn or_guarded(
        &self,
        argv: &[String],
        plain: Option<String>,
        cap: Duration,
        logged: bool,
    ) -> fastgate_diag::Result<Said> {
        if let Some(printed) = plain {
            return Ok(Said {
                printed: each_line(&printed),
                exit: Some(0),
            });
        }
        let mut printed = String::new();
        let mut keep = |line: &str| {
            printed.push_str(line);
            printed.push('\n');
            logged
        };
        let ended = self.run_lines(argv, Binding::Tool, cap, &mut keep, &mut |_| {})?;
        Ok(Said {
            printed,
            exit: ended.exit,
        })
    }

    /// What `argv` printed on stdout, asked as a plain child of this process in the target's
    /// environment and folder, because such a question ends in milliseconds and a supervised child
    /// costs tens of them. A plain child stays in this process's unit, so the run's memory cap and
    /// retirement still cover it. `None` under a wrapper, which decides where the program lives,
    /// with a setting that is not text, and when the question fails: the guard's log and error keep
    /// what the program said.
    pub fn ask_plainly(&self, argv: &[String], cap: Duration) -> Option<String> {
        let (program, args) = argv.split_first()?;
        let query = ToolQuery::new(program, args, &self.root);
        self.ask_with(&query, Some(cap), None)
    }

    fn ask_with(
        &self,
        query: &ToolQuery,
        fallback: Option<Duration>,
        probes: Option<&Probes<'_>>,
    ) -> Option<String> {
        if !self.wrap.is_empty()
            || query.cwd != self.root
            || (probes.is_none() && fallback.is_none())
        {
            return None;
        }
        let text = |(name, value): (std::ffi::OsString, std::ffi::OsString)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        };
        let env: Option<BTreeMap<String, String>> = self
            .tool_environment(|_| true)
            .into_iter()
            .map(text)
            .collect();
        let env = env?;
        probes
            .and_then(|seen| seen.get(query, &env))
            .or_else(|| ask_tool(query, &env, fallback?).ok())
    }
}

/// `printed` as the guard gives it: each line ended by one newline.
fn each_line(printed: &str) -> String {
    let mut lines = String::with_capacity(printed.len() + 1);
    for line in printed.lines() {
        lines.push_str(line);
        lines.push('\n');
    }
    lines
}

#[cfg(all(test, unix))]
mod tests;
