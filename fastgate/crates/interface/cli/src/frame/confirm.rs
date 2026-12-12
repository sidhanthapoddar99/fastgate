//! Interactive confirmation goes to stderr so command results still go through the frame.

use std::io::{self, IsTerminal, Write};

pub(crate) fn confirm(json: bool, preview: &str) -> io::Result<bool> {
    if json || !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Ok(false);
    }
    {
        let mut out = io::stderr().lock();
        write!(out, "{preview}\nApply this change? Type yes to proceed: ")?;
        out.flush()?;
    }
    let mut reply = String::new();
    io::stdin().read_line(&mut reply)?;
    Ok(reply.trim() == "yes")
}
