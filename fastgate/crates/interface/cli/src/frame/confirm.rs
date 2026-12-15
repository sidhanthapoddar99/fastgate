//! Interactive confirmation goes to stderr so command results still go through the frame.

use std::io::{self, IsTerminal, Write};

/// What the person said, or that there was no terminal to ask them on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Yes,
    No,
    /// `--json`, or stdin or stderr is not a terminal, so nobody was asked.
    NotAsked,
}

/// Shows `preview` and asks `question`; only a typed `yes` is a yes.
pub(crate) fn ask(json: bool, preview: &str, question: &str) -> io::Result<Answer> {
    if json || !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Ok(Answer::NotAsked);
    }
    {
        let mut out = io::stderr().lock();
        write!(out, "{preview}\n{question} Type yes to proceed: ")?;
        out.flush()?;
    }
    let mut reply = String::new();
    io::stdin().read_line(&mut reply)?;
    Ok(if reply.trim() == "yes" {
        Answer::Yes
    } else {
        Answer::No
    })
}

pub(crate) fn confirm(json: bool, preview: &str) -> io::Result<bool> {
    Ok(ask(json, preview, "Apply this change?")? == Answer::Yes)
}
